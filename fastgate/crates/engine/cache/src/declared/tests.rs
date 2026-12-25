use super::*;
use crate::input::compare_inputs;
use fastgate_workspace::config::{Find, LoadOptions, load, test_project};
use std::{fs, sync::Arc, time::Duration};

// Its search path and the tool link it makes use Unix paths.
#[cfg(unix)]
mod absent;
mod around;
mod boundaries;
mod derived;
mod everything;
mod exclusions;
#[cfg(unix)]
mod hints;
mod ignored;
mod leads;
mod listing;
mod lists;
pub(crate) mod whole;

struct Fixture {
    _repo: tempfile::TempDir,
    project: fastgate_workspace::config::Loaded,
}

/// A boundary of `paths` whose check `t` is a command that reads `reads` too. Both are entries of a
/// list, as the file has them.
fn boundary(paths: &str, reads: &str) -> String {
    format!(
        "paths: [{paths}]\ncustom:\n  t: {{ type: test, run: [/bin/sh, test.sh], reads: [{reads}] }}\n"
    )
}

impl Fixture {
    fn new(folder: &str, when: &str, path: Option<&str>) -> Self {
        Self::in_repo(crate::test_temp::tempdir(), folder, when, path)
    }

    fn in_repo(repo: tempfile::TempDir, folder: &str, when: &str, path: Option<&str>) -> Self {
        let root = repo.path().join(folder);
        fs::create_dir_all(&root).unwrap();
        let suite = boundary(path.unwrap_or("test.sh"), "") + &format!("when: {when}\n");
        test_project::write(
            &root,
            &[
                (
                    "boundaries/single.yaml",
                    "paths: [unit.sh]\ncustom:\n  unit: { type: test, run: [/bin/true], reads: [] }\n",
                ),
                ("boundaries/suite.yaml", &suite),
            ],
        );
        fs::write(root.join("unit.sh"), "exit 0\n").unwrap();
        fs::write(root.join("test.sh"), "exit 0\n").unwrap();
        fs::write(root.join("owned-by-t.txt"), "stable\n").unwrap();
        fs::write(root.join("Cargo.lock"), "# original\n").unwrap();
        git(repo.path(), &["init", "-q"]);
        git(repo.path(), &["add", "--", "."]);

        let project = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
        Self {
            _repo: repo,
            project,
        }
    }

    fn request<'a>(&'a self, root: &'a Path, tools: &'a [String]) -> Request<'a> {
        request_for_project(&self.project, root, tools)
    }

    /// What a run of `t` is keyed by now.
    fn keyed(&self) -> Result<RunInputs, Unkeyable> {
        keyed(&self.request(&self.project.root, &[]), &Derived::default())
    }

    /// Whether a new text in the file at `path` changes the key of a run.
    fn moves(&self, path: &str, text: &str) -> bool {
        let before = self.keyed().unwrap();
        assert!(same_key(&before, &self.keyed().unwrap()), "nothing changed");
        self.write(path, text);
        !same_key(&before, &self.keyed().unwrap())
    }

    /// Has Git track every file, also those the fixture told it to ignore.
    fn track(&self) {
        git(&self.project.root, &["add", "--force", "--all"]);
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.project.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

fn request_for_project<'a>(
    project: &'a fastgate_workspace::config::Loaded,
    root: &'a Path,
    tools: &'a [String],
) -> Request<'a> {
    let mut names = project.config.runs.keys().map(String::as_str);
    let name = names.find(|name| name.ends_with(".t"));
    let name = name.expect("the check `t` of a boundary");
    Request {
        root,
        cwd: project.config.runs[name].cwd.as_deref().unwrap_or(root),
        compiled: &project.compiled,
        targets: BTreeSet::from([name]),
        tools,
        configs: std::slice::from_ref(&project.file),
        // A Unix search path reads as one bad folder name on Windows.
        search: OsStr::new(if cfg!(windows) { "" } else { "/usr/bin:/bin" }),
        project: &project.project,
        around: Around {
            own: true,
            ..Around::default()
        },
        over: Sees::Everything,
    }
}

/// The full name of the one check that `request` is for.
fn asked<'a>(request: &Request<'a>) -> &'a str {
    let mut names = request.targets.iter();
    names.next().copied().expect("one check")
}

/// What a pass keys for `request`, with what a language derived, in a listing of its own.
fn verdict(request: &Request<'_>, derived: &Derived<'_>) -> Result<RunInputs, Unkeyable> {
    collect_shared_verdict(request, derived, &look(request)?, deadline())
}

/// What a run of the check `t` is keyed by: the checkout as far as its boundary reaches.
fn keyed(request: &Request<'_>, derived: &Derived<'_>) -> Result<RunInputs, Unkeyable> {
    let place = Arc::new(place(request));
    let listing =
        Listing::look_scoped(place, deadline(), request.project, [asked(request)], false)?;
    let mut inputs = collect_shared_verdict(request, derived, &listing, deadline())?;
    inputs.scope_to_boundary(request, asked(request), &listing.outputs(request)?)?;
    Ok(inputs)
}

/// Whether a verdict of `before` still holds at `after`, with no secret to hide in the reason.
fn verified(
    before: &RunInputs,
    after: &RunInputs,
    outputs: Option<&mut Outputs>,
) -> Result<(), Unkeyable> {
    let visible = |path: &Path| crate::files::ignored::visible_path(path, |_| false);
    before.verify_with_names(after, outputs, &visible, &|_| None)
}

fn same_key(left: &RunInputs, right: &RunInputs) -> bool {
    compare_inputs(left.stamps(), right.stamps()).is_ok()
        && left.whole().parts() == right.whole().parts()
}

thread_local! {
    /// Where the looks of this test keep their indexes.
    static INDEXES: tempfile::TempDir = tempfile::tempdir().unwrap();
}

/// The checkout of `request` now.
fn look<'a>(request: &Request<'a>) -> Result<Listing<'a>, Unkeyable> {
    Listing::look(Arc::new(place(request)), deadline(), false)
}

fn place<'a>(request: &Request<'a>) -> Place<'a> {
    let repo = fastgate_workspace::git::Repo::open(request.root).unwrap();
    Place {
        compiled: request.compiled,
        exclude: request.project.fastignore.prefixed(Path::new(&repo.prefix)),
        repo,
        folder: INDEXES.with(|folder| folder.path().to_owned()),
        hints: Hints::new(),
    }
}

/// Load the rules into both the cache walk and the compiled boundary filters.
fn ignore(fixture: &mut Fixture, path: &str, text: &str) {
    let root = &fixture.project.root;
    commit_rules(root, path, text);
    fixture.project = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
}

fn commit_rules(root: &Path, path: &str, text: &str) {
    fs::write(root.join(path), text).unwrap();
    git(root, &["add", "--", path]);
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "project ignore rules",
        ],
    );
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

/// A tool every test machine has, as a declared command names it: the shell on Unix. Windows has
/// no `/bin/sh`, so there this test binary stands in.
fn shell() -> String {
    if cfg!(windows) {
        let exe = std::env::current_exe().unwrap();
        exe.to_str().expect("a UTF-8 test binary path").to_owned()
    } else {
        "/bin/sh".to_owned()
    }
}

fn git(root: &Path, args: &[&str]) {
    fastgate_base::test_git::git(root, args);
}

#[test]
fn review_regression_a_declared_subproject_rechecks_its_script() {
    let fixture = Fixture::new("sub", "always", Some("test.sh"));
    assert!(fixture.moves("test.sh", "exit 1\n"));
}

#[test]
fn review_regression_a_declared_subproject_rechecks_its_lockfile() {
    let fixture = Fixture::new("sub", "always", Some("test.sh"));
    assert!(fixture.moves("Cargo.lock", "# changed\n"));
}

#[test]
fn review_regression_a_check_that_runs_when_asked_rechecks_its_owned_script() {
    let fixture = Fixture::new("", "asked", Some("test.sh"));
    assert!(fixture.moves("test.sh", "exit 1\n"));
}

#[test]
fn review_regression_a_check_that_runs_on_a_change_rechecks_its_owned_script() {
    let fixture = Fixture::new("", "change", Some("test.sh"));
    assert!(fixture.moves("test.sh", "exit 1\n"));
}

#[cfg(unix)]
#[test]
fn symlinked_project_roots_still_hash_working_file_bytes() {
    use std::{
        fs::{File, FileTimes},
        os::unix::fs::symlink,
    };

    let fixture = Fixture::new("", "always", Some("test.sh"));
    let aliases = tempfile::tempdir().unwrap();
    let alias = aliases.path().join("checkout");
    symlink(&fixture.project.root, &alias).unwrap();

    let tools = [shell()];
    let request = fixture.request(&alias, &tools);
    let key = || keyed(&request, &Derived::default()).unwrap();
    let before = key();
    assert!(same_key(&before, &key()));
    let script = alias.join("test.sh");
    let modified = fs::metadata(&script).unwrap().modified().unwrap();
    fs::write(&script, "exit 1\n").unwrap();
    File::open(&script)
        .unwrap()
        .set_times(FileTimes::new().set_modified(modified))
        .unwrap();

    assert!(!same_key(&key(), &before));
}

#[test]
fn a_declared_pass_compares_the_consuming_checkout_inventory() {
    let first = Fixture::new("sub", "always", Some("test.sh"));
    let other = Fixture::new("sub", "always", Some("test.sh"));
    let pass = first.keyed().unwrap();
    assert!(same_key(&pass, &other.keyed().unwrap()));
    other.write("Cargo.lock", "# changed\n");
    assert!(!same_key(&pass, &other.keyed().unwrap()));
}

const WITHOUT_PACKAGES: &str = "test.sh, 'app/**', '!app/node_modules', '!app/node_modules/**'";

/// A project whose check `t` has these paths and reads.
fn owned_tree(paths: &str, reads: &str) -> Fixture {
    let mut fixture = Fixture::new("", "always", None);
    let root = &fixture.project.root;
    let suite = boundary(paths, reads);
    test_project::write(root, &[("boundaries/suite.yaml", &suite)]);
    fs::write(root.join(".git/info/exclude"), "/app/\n/dependency/\n").unwrap();
    fs::create_dir_all(root.join("app/node_modules-copy")).unwrap();
    fs::write(root.join("app/node_modules-copy/source.txt"), "before").unwrap();
    fixture.project = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    fixture
}

#[cfg(unix)]
fn linked_dependencies() -> Fixture {
    let fixture = owned_tree(WITHOUT_PACKAGES, "");
    let root = &fixture.project.root;
    fs::create_dir(root.join("dependency")).unwrap();
    std::os::unix::fs::symlink("../dependency", root.join("app/node_modules")).unwrap();
    fixture
}

#[cfg(unix)]
#[test]
fn a_file_outside_the_exclusion_still_invalidates_the_run() {
    let fixture = linked_dependencies();
    fixture.track();
    assert!(fixture.moves("app/node_modules-copy/source.txt", "after"));
}

#[test]
fn reads_and_later_paths_still_stamp_files_in_an_excluded_tree() {
    let fixture = owned_tree(
        &format!("{WITHOUT_PACKAGES}, 'app/node_modules/owned.*'"),
        "'app/node_modules/read.*'",
    );
    let names = ["read.txt", "owned.txt", "excluded.txt"];
    let at = |name: &str| format!("app/node_modules/{name}");
    for name in names {
        fixture.write(&at(name), "before");
    }
    fixture.track();
    let moved = names.map(|name| fixture.moves(&at(name), "after"));
    assert_eq!(moved, [true, true, false]);
}

/// A run whose command is computed looks at the whole checkout, where the paths of a boundary count
/// as they do in a look over one check's files.
#[test]
fn a_look_at_the_whole_checkout_holds_the_same_owned_files() {
    let fixture = owned_tree(WITHOUT_PACKAGES, "");
    fixture.write("app/node_modules/excluded.txt", "before");
    fixture.track();
    let files = || {
        let request = fixture.request(&fixture.project.root, &[]);
        let listing = look(&request).unwrap();
        let derived = Derived::default();
        let mut wide = collect_shared_verdict(&request, &derived, &listing, deadline()).unwrap();
        let outputs = listing.outputs(&request).unwrap();
        wide.scope_to_boundary(&request, asked(&request), &outputs)
            .unwrap();
        let narrow = fixture.keyed().unwrap();
        assert_eq!(wide.whole().parts()[0], narrow.whole().parts()[0]);
        narrow.whole().parts()[0]
    };
    let before = files();
    fixture.write("app/node_modules/excluded.txt", "after");
    assert_eq!(before, files());
    fixture.write("app/node_modules-copy/source.txt", "after");
    assert_ne!(before, files());
}
