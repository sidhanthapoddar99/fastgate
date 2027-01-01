//! Builds of a small workspace, from records of what each unit read before and now.

use super::super::super::locate::UnitLocation;
use super::*;
use crate::metadata::runner::Metadata;
use fastgate_base::fs::inspect::Identity;
use fastgate_base::test_git::git;
use serde_json::json;

/// Paths from the workspace root with what each holds. `-` stands for a file that is not there.
type Files<'a> = &'a [(&'a str, &'a str)];

struct Build {
    session: Session,
    root: PathBuf,
}

/// `web` uses `core` through `api`, and `lab` uses `api` in its tests only. `far` uses `lab`, and
/// `lone` uses none of them.
fn metadata(root: &Path) -> Metadata {
    let package = |name: &str, uses: &[(&str, Option<&str>)]| {
        let uses = uses
            .iter()
            .map(|(name, kind)| json!({"name": name, "kind": kind, "path": root.join(name)}));
        json!({
            "id": name, "name": name, "version": "0.1.0", "targets": [],
            "manifest_path": root.join(name).join("Cargo.toml"),
            "dependencies": uses.collect::<Vec<_>>(),
        })
    };
    let packages = [
        package("core", &[]),
        package("api", &[("core", None)]),
        package("web", &[("api", None)]),
        package("lab", &[("api", Some("dev"))]),
        package("far", &[("lab", None)]),
        package("lone", &[]),
    ];
    let metadata = json!({
        "packages": packages, "workspace_members": [], "workspace_default_members": [],
        "workspace_root": root, "target_directory": root.join("target"),
    });
    serde_json::from_value(metadata).unwrap()
}

fn library() -> Kind {
    let (package, name) = (String::new(), String::new());
    Kind::Library { package, name }
}

impl Build {
    fn new(root: &Path) -> Self {
        let root = fastgate_base::path::canonical(root).unwrap();
        let target = root.join("target");
        let session = Session::begin(&metadata(&root), (&target, &target), "", true);
        Self { session, root }
    }

    fn record(&self, package: &str, files: Files<'_>) -> UnitRecord {
        let entry = |content: &str| match content {
            "-" => InputRecord::Absent,
            _ => InputRecord::File {
                link_target: None,
                stat: Identity::from_parts(1, 1, 1, (1, 0), Some((1, 0)), 0o644),
                sha256: content.to_owned(),
            },
        };
        let inputs = files.iter();
        UnitRecord {
            unit_key: PathBuf::from(package),
            invoked: (1, 0),
            package_root: self.root.join(package),
            compiler: "rustc".into(),
            wrappers: String::new(),
            dep_info: None,
            inputs: inputs
                .map(|(path, content)| (self.root.join(path), entry(content)))
                .collect(),
            env: BTreeSet::new(),
            helpers: None,
            named: true,
        }
    }

    fn add(&mut self, kind: Kind, prior: Option<&UnitRecord>, now: &UnitRecord) {
        self.session.why.compiled(&kind, prior, now);
        let unit = UnitLocation {
            unit_key: now.unit_key.clone(),
            unit_dir: None,
            fp_json: None,
            invoked_path: PathBuf::new(),
            dep_info: None,
            package_root: now.package_root.clone(),
            label: String::new(),
            kind,
            equal: Vec::new(),
        };
        let units = &mut self.session.all_compiled;
        units.insert(unit.unit_key.clone(), unit);
    }

    /// Compiles the one unit of `package`, which read `before` the last time and reads `now`.
    fn compile(mut self, package: &str, kind: Kind, before: Files<'_>, now: Files<'_>) -> Self {
        let (prior, now) = (self.record(package, before), self.record(package, now));
        self.add(kind, Some(&prior), &now);
        self
    }

    /// Compiles a unit whose own files are as they were.
    fn follow(self, package: &str, kind: Kind) -> Self {
        let file = format!("{package}/src/lib.rs");
        let files = [(file.as_str(), "same")];
        self.compile(package, kind, &files, &files)
    }

    fn cause(&self) -> Option<Cause> {
        self.session.rebuilt().expect("it compiled something").cause
    }
}

const OLD: Files<'static> = &[("core/src/lib.rs", "old")];
const NEW: Files<'static> = &[("core/src/lib.rs", "new")];

fn edit(build: &Build) -> Option<(String, u32, String)> {
    match build.cause() {
        Some(Cause::Edit {
            package,
            users,
            content,
        }) => Some((package, users, content)),
        _ => None,
    }
}

#[test]
fn an_edit_counts_when_only_its_package_and_the_users_of_that_were_compiled() {
    let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let edited = |root: &Path, now| Build::new(root).compile("core", library(), OLD, now);
    let build = edited(here.path(), NEW)
        .follow("api", library())
        .follow("lab", Kind::Other);
    let (package, users, content) = edit(&build).expect("one edit");
    assert_eq!((package.as_str(), users), ("core", 3));
    assert_eq!(build.session.rebuilt().unwrap().packages, 3);

    let same = edit(&edited(there.path(), NEW)).unwrap().2;
    assert_eq!(same, content, "the same edit in another checkout");
    let other = [("core/src/lib.rs", "newer")];
    assert_ne!(edit(&edited(there.path(), &other)).unwrap().2, content);

    // Only the tests of `lab` use `core`, so an edit of `core` cannot be why `far` was compiled.
    for unrelated in ["far", "lone"] {
        let build = edited(here.path(), NEW).follow(unrelated, library());
        assert_eq!(build.cause(), None, "{unrelated}");
    }
}

#[test]
fn two_edits_or_one_of_a_packages_own_tests_name_no_package() {
    let dir = tempfile::tempdir().unwrap();
    let tests = Build::new(dir.path()).compile("core", Kind::Other, OLD, NEW);
    assert_eq!(tests.cause(), None);
    let (old, new) = ([("api/src/lib.rs", "old")], [("api/src/lib.rs", "new")]);
    let two = Build::new(dir.path())
        .compile("core", library(), OLD, NEW)
        .compile("api", library(), &old, &new);
    assert_eq!(two.cause(), None);
}

/// A repository and a linked worktree of it.
fn checkouts(dir: &Path) -> [PathBuf; 2] {
    let [main, linked] = ["main", "linked"].map(|name| dir.join(name));
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let path = linked.to_str().unwrap();
    git(&main, &["worktree", "add", "-q", "-b", "other", path]);
    [main, linked]
}

/// Where Git itself says that its file `name` is.
fn git_path(root: &Path, name: &str) -> String {
    let args = ["rev-parse", "--path-format=absolute", "--git-path", name];
    git(root, &args).trim().to_owned()
}

#[test]
fn a_commit_counts_when_no_file_of_the_project_changed_in_either_kind_of_checkout() {
    let dir = tempfile::tempdir().unwrap();
    for root in &checkouts(dir.path()) {
        let (log, head) = (git_path(root, "logs/HEAD"), git_path(root, "refs/heads/x"));
        let files = |holds: &'static str| {
            let script = ("core/build.rs", "same");
            [(log.as_str(), holds), (head.as_str(), holds), script]
        };
        let script = || Build::new(root).compile("core", Kind::ScriptRun, &files("1"), &files("2"));
        let names = ["logs/HEAD", "refs/heads"].map(str::to_owned).to_vec();
        let moved = Cause::Git {
            watches: [("core".to_owned(), names)].into(),
        };
        let build = script().follow("api", library());
        assert_eq!(build.cause(), Some(moved), "{}", root.display());

        assert_eq!(script().follow("lone", library()).cause(), None);
        let (old, new) = ([("api/src/lib.rs", "old")], [("api/src/lib.rs", "new")]);
        let edited = script().compile("api", library(), &old, &new);
        assert_eq!(edited.cause(), None, "an edit and a commit");
    }
}

#[test]
fn a_missing_file_of_git_counts_unless_another_file_is_missing_too() {
    let dir = tempfile::tempdir().unwrap();
    let [_, linked] = checkouts(dir.path());
    let head: Files<'_> = &[("core/../.git/HEAD", "-")];
    let build = Build::new(&linked).compile("core", Kind::ScriptRun, head, head);
    let names = vec!["HEAD (missing)".to_owned()];
    let watches = [("core".to_owned(), names)].into();
    assert_eq!(build.cause(), Some(Cause::Git { watches }));

    let both: Files<'_> = &[("core/../.git/HEAD", "-"), ("core/local.toml", "-")];
    let build = Build::new(&linked).compile("core", Kind::ScriptRun, both, both);
    assert_eq!(build.cause(), None);
}

#[test]
fn a_build_that_no_file_explains_has_no_cause() {
    let dir = tempfile::tempdir().unwrap();
    let edited = || Build::new(dir.path()).compile("core", library(), OLD, NEW);
    assert!(edited().cause().is_some());

    let untouched = Build::new(dir.path()).follow("core", library());
    assert_eq!(untouched.cause(), None, "nothing that it reads changed");

    let mut first = edited();
    let now = first.record("api", &[("api/src/lib.rs", "same")]);
    first.add(library(), None, &now);
    assert_eq!(first.cause(), None, "no record of the build before");

    let changes: [fn(&mut UnitRecord); 3] = [
        |prior| prior.compiler.push('x'),
        |prior| prior.wrappers.push('x'),
        |prior| prior.package_root.push("elsewhere"),
    ];
    for change in changes {
        let mut build = edited();
        let mut prior = now.clone();
        change(&mut prior);
        build.add(library(), Some(&prior), &now);
        assert_eq!(build.cause(), None);
    }

    for (fresh, known) in [(true, true), (false, false)] {
        let mut build = edited();
        let message = format!(
            "{{\"reason\":\"compiler-artifact\",\"package_id\":\"registry+x#dep@1.0.0\",\"fresh\":{fresh}}}\n"
        );
        build.session.observe_piece(message.as_bytes());
        assert_eq!(build.cause().is_some(), known, "a dependency from outside");
    }
}
