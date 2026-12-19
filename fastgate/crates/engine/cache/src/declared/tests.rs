use super::*;
use crate::input::compare_inputs;
use fastgate_workspace::config::{Find, LoadOptions, load};
use std::{cell::RefCell, fs, process::Command, sync::Arc, time::Duration};

// Its search path and the tool link it makes use Unix paths.
#[cfg(unix)]
mod absent;
mod around;
mod boundaries;
mod derived;
mod exclusions;
mod listing;
pub(crate) mod whole;

/// Why a walk that meets an ignored dependency store gives no key.
const UNPROVEN: &str = "an ignored dependency store has no installed-content proof";

/// Whether a later inventory matches the one a pass recorded.
enum Lookup {
    Hit(String),
    Miss(()),
}

struct Fixture {
    _repo: tempfile::TempDir,
    project: fastgate_workspace::config::Loaded,
    /// The one text the project's config files were written from.
    config: String,
    passed: RefCell<Option<(String, Vec<InputStamp>)>>,
}

impl Fixture {
    fn new(folder: &str, selection: &str, path: Option<&str>) -> Self {
        Self::in_repo(crate::test_temp::tempdir(), folder, selection, path)
    }

    fn in_repo(repo: tempfile::TempDir, folder: &str, selection: &str, path: Option<&str>) -> Self {
        let root = repo.path().join(folder);
        fs::create_dir_all(&root).unwrap();
        let path = path.unwrap_or("test.sh");
        let config = format!(
            r#"
[boundary.single]
paths = ["unit.sh"]
[boundary.suite]
paths = ["{path}"]

[target.unit]
boundary = "single"
runner = "command"
command = ["/bin/true"]

[target.t]
boundary = "suite"
runner = "command"
selection = "{selection}"
cache-inputs = "declared"
command = ["/bin/sh", "test.sh"]
"#
        );
        fastgate_workspace::config::migrate::write_test_project(
            root.join("fastgate.toml"),
            &config,
        )
        .unwrap();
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
            config,
            passed: RefCell::new(None),
        }
    }

    fn remember(&self, origin: &str, inputs: Vec<InputStamp>) {
        assert!(!inputs.is_empty(), "a pass needs declared inputs");
        *self.passed.borrow_mut() = Some((origin.into(), inputs));
    }

    fn collect(&self) -> Vec<InputStamp> {
        self.collect_at(&self.project.root)
    }

    fn collect_at(&self, root: &Path) -> Vec<InputStamp> {
        verdict(&self.request(root, &[shell()]), &Derived::default())
            .unwrap()
            .into_stamps()
    }

    fn request<'a>(&'a self, root: &'a Path, tools: &'a [String]) -> Request<'a> {
        request_for_project(&self.project, root, tools)
    }

    fn run_inputs(&self) -> Result<Vec<InputStamp>, Unkeyable> {
        verdict(&self.request(&self.project.root, &[]), &Derived::default())
            .map(RunInputs::into_stamps)
    }

    fn edited_input_misses(&self, path: &str, new: &str) {
        self.remember("previous", self.collect());
        assert!(matches!(self.lookup(), Lookup::Hit(_)));
        fs::write(self.project.root.join(path), new).unwrap();
        assert!(
            matches!(self.lookup(), Lookup::Miss(_)),
            "the edit to {path} was reused"
        );
    }

    fn lookup(&self) -> Lookup {
        self.lookup_inputs(&self.collect())
    }

    fn lookup_inputs(&self, inputs: &[InputStamp]) -> Lookup {
        match &*self.passed.borrow() {
            Some((origin, saved)) if compare_inputs(saved, inputs).is_ok() => {
                Lookup::Hit(origin.clone())
            }
            _ => Lookup::Miss(()),
        }
    }
}

fn request_for_project<'a>(
    project: &'a fastgate_workspace::config::Loaded,
    root: &'a Path,
    tools: &'a [String],
) -> Request<'a> {
    Request {
        root,
        cwd: project.config.runs["t"].cwd.as_deref().unwrap_or(root),
        compiled: &project.compiled,
        targets: BTreeSet::from(["t"]),
        tools,
        configs: std::slice::from_ref(&project.file),
        // A Unix search path reads as one bad folder name on Windows.
        search: OsStr::new(if cfg!(windows) { "" } else { "/usr/bin:/bin" }),
        project: &project.project,
        around: Around::default(),
        over: Over::Declared,
    }
}

/// What a pass keys for `request`, with what a language derived, in a listing of its own.
fn verdict(request: &Request<'_>, derived: &Derived<'_>) -> Result<RunInputs, Unkeyable> {
    collect_shared_verdict(request, derived, &look(request)?, deadline())
}

thread_local! {
    /// Where the looks of this test keep their indexes.
    static INDEXES: tempfile::TempDir = tempfile::tempdir().unwrap();
}

/// The checkout of `request` now.
fn look<'a>(request: &Request<'a>) -> Result<Listing<'a>, Unkeyable> {
    Listing::look(Arc::new(place(request)), deadline())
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
    Instant::now() + Duration::from_secs(2)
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

/// Runs git with no variable from the caller, so a calling hook's `GIT_DIR` never reaches it.
/// Windows has no fixed path for git, so there it is found on `PATH`, the one variable kept.
fn git(root: &Path, args: &[&str]) {
    let mut command = Command::new(if cfg!(windows) { "git" } else { "/usr/bin/git" });
    command.args(args).current_dir(root).env_clear();
    if cfg!(windows) {
        command.env("PATH", std::env::var_os("PATH").unwrap_or_default());
    }
    assert!(command.status().unwrap().success());
}

#[test]
fn review_regression_a_declared_subproject_rechecks_its_script() {
    Fixture::new("sub", "default", Some("test.sh")).edited_input_misses("test.sh", "exit 1\n");
}

#[test]
fn review_regression_a_declared_subproject_rechecks_its_lockfile() {
    Fixture::new("sub", "default", Some("test.sh"))
        .edited_input_misses("Cargo.lock", "# changed\n");
}

#[test]
fn review_regression_a_declared_opt_in_target_rechecks_its_owned_script() {
    Fixture::new("", "opt-in", Some("test.sh")).edited_input_misses("test.sh", "exit 1\n");
}

#[test]
fn review_regression_a_declared_affected_target_rechecks_its_owned_script() {
    Fixture::new("", "affected", Some("test.sh")).edited_input_misses("test.sh", "exit 1\n");
}

#[cfg(unix)]
#[test]
fn symlinked_project_roots_still_hash_working_file_bytes() {
    use std::{
        fs::{File, FileTimes},
        os::unix::fs::symlink,
    };

    let fixture = Fixture::new("", "default", Some("test.sh"));
    let aliases = tempfile::tempdir().unwrap();
    let alias = aliases.path().join("checkout");
    symlink(&fixture.project.root, &alias).unwrap();

    let before = fixture.collect_at(&alias);
    let script = alias.join("test.sh");
    let modified = fs::metadata(&script).unwrap().modified().unwrap();
    fs::write(&script, "exit 1\n").unwrap();
    File::open(&script)
        .unwrap()
        .set_times(FileTimes::new().set_modified(modified))
        .unwrap();

    assert_ne!(fixture.collect_at(&alias), before);
}

#[test]
fn a_declared_pass_compares_the_consuming_checkout_inventory() {
    let first = Fixture::new("sub", "default", Some("test.sh"));
    let other = Fixture::new("sub", "default", Some("test.sh"));
    first.remember("first", first.collect());
    let lookup = || first.lookup_inputs(&other.collect());
    assert!(matches!(lookup(), Lookup::Hit(id) if id == "first"));
    fs::write(other.project.root.join("Cargo.lock"), "# changed\n").unwrap();
    assert!(matches!(lookup(), Lookup::Miss(_)));
}

const EXCLUDED_TREE: &str = r#""app/node_modules", "app/node_modules/**""#;

fn owned_tree(except: &str, reads: &str, later: &str) -> Fixture {
    let mut fixture = Fixture::new("", "default", None);
    let root = &fixture.project.root;
    let config = format!(
        "{}\nreads = [{reads}]\n\n[[rule]]\npaths = [\"app/**\"]\nexcept = [{except}]\nowner = \"t\"\n{later}",
        fixture.config
    );
    let config = if config.contains("[cache]") {
        config.replacen("[cache]", "[cache]\ngit-ignore = false", 1)
    } else {
        format!("{config}\n[cache]\ngit-ignore = false\n")
    };
    fastgate_workspace::config::migrate::write_test_project(&fixture.project.file, &config)
        .unwrap();
    fixture.config = config;
    fs::write(root.join(".git/info/exclude"), "/app/\n/dependency/\n").unwrap();
    fs::create_dir_all(root.join("app/node_modules-copy")).unwrap();
    fs::write(root.join("app/node_modules-copy/source.txt"), "before").unwrap();
    fixture.project = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    fixture
}

#[cfg(unix)]
fn linked_dependencies(except: &str) -> Fixture {
    let fixture = owned_tree(except, "", "\n[cache]\ndefault-excludes = false\n");
    let root = &fixture.project.root;
    fs::create_dir(root.join("dependency")).unwrap();
    std::os::unix::fs::symlink("../dependency", root.join("app/node_modules")).unwrap();
    fixture
}

fn prime_run(fixture: &Fixture) {
    fixture.remember("previous", fixture.run_inputs().unwrap());
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Hit(id) if id == "previous"
    ));
}

#[cfg(unix)]
#[test]
fn a_fully_excluded_linked_directory_allows_a_declared_run_hit() {
    prime_run(&linked_dependencies(EXCLUDED_TREE));
}

#[cfg(unix)]
#[test]
fn a_file_outside_the_exclusion_still_invalidates_the_run() {
    let fixture = linked_dependencies(EXCLUDED_TREE);
    prime_run(&fixture);
    fs::write(
        fixture
            .project
            .root
            .join("app/node_modules-copy/source.txt"),
        "after",
    )
    .unwrap();
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Miss(_)
    ));
}

#[cfg(unix)]
#[test]
fn excluding_only_the_descendants_does_not_prune_a_linked_directory() {
    let fixture = linked_dependencies(r#""app/node_modules/**""#);
    match fixture.run_inputs() {
        Err(why) => assert!(why.0.contains("linked directory"), "{}", why.0),
        Ok(_) => panic!("a partially excluded link was pruned"),
    }
}

#[test]
fn independent_reads_and_owners_still_stamp_files_in_an_excluded_tree() {
    let fixture = owned_tree(
        EXCLUDED_TREE,
        r#""app/node_modules/read.*""#,
        "\n[[rule]]\npaths = [\"app/node_modules/owned.*\"]\nowner = \"t\"\n",
    );
    let root = fixture.project.root.join("app/node_modules");
    fs::create_dir(&root).unwrap();
    for name in ["read.txt", "owned.txt", "excluded.txt"] {
        fs::write(root.join(name), name).unwrap();
    }
    let inputs = fixture.run_inputs().unwrap();
    let has = |name: &str| {
        let path = Path::new("app/node_modules").join(name);
        inputs.iter().any(|input| input.key().0 == path)
    };
    assert!(has("read.txt"));
    assert!(has("owned.txt"));
    assert!(!has("excluded.txt"));
}

mod git_ignore;
