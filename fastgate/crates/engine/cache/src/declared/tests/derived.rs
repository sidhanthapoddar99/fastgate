//! The key of a Rust target: each input in the reach of its boundary changes it, an input of
//! another boundary does not, and an unchanged tree keys alike in two runs and two checkouts of
//! one commit.

use super::{declared_alone, git, keyed, look, request_for_project, verdict};
use crate::Unkeyable;
use crate::declared::{Derived, Hints, Sees};
use crate::input::InputStamp;
use crate::ordinary::{KeyedRun, Results, VerdictScope};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{Find, LoadOptions, Loaded, load};
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

const CONFIG: &str = r#"
[boundary.suite]
paths = ["a/**"]
uses = ["shared"]
[boundary.shared]
paths = ["shared/**"]
[boundary.other]
paths = ["b/**"]
[target.t]
boundary = "suite"
runner = "rust"
packages = ["a"]
reads = ["fixtures/**"]
"#;

const FILES: [(&str, &str); 9] = [
    ("fastgate.toml", CONFIG),
    (
        "Cargo.toml",
        "[workspace]\nmembers = [\"a\", \"b\", \"shared\"]\n",
    ),
    ("Cargo.lock", "version = 4\n"),
    (
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"1.100.1\"\n",
    ),
    ("a/Cargo.toml", "[package]\nname = \"a\"\n"),
    ("a/src/lib.rs", "pub fn a() {}\n"),
    ("shared/src/lib.rs", "pub fn shared() {}\n"),
    ("b/src/lib.rs", "pub fn b() {}\n"),
    ("fixtures/data.txt", "one\n"),
];

/// One checkout of the fixture repository and the store its keys are made with.
struct Checkout {
    root: PathBuf,
    project: Loaded,
}

impl Checkout {
    fn open(root: PathBuf) -> Self {
        let project = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
        Self { root, project }
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// The target's key, with the toolchain report and environment value given.
    fn key(&self, store: &Results, rustc: &str, value: &str) -> String {
        let folders = [self.root.join("a"), self.root.join("shared")];
        let files = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"].map(|f| self.root.join(f));
        let derived = Derived {
            folders: &folders,
            files: &files,
        };
        let mut request = request_for_project(&self.project, &self.root, &[]);
        request.over = Sees::Folders;
        let inputs = keyed(&request, &derived).unwrap();
        let git = self.common_git_dir();
        let scope = VerdictScope {
            root: &self.root,
            common_git_dir: &git,
            project_prefix: "",
        };
        let action = [OsString::from("test:rust")];
        let environment = [(OsString::from("FIXTURE"), OsString::from(value))];
        let facts = [("rustc".to_owned(), rustc.to_owned())];
        let run = KeyedRun {
            action: &action,
            settings: &[],
            environment: &environment,
            configs: std::slice::from_ref(&self.project.file),
            inputs: inputs.stamps(),
            whole: Some(inputs.whole()),
            facts: &facts,
        };
        store.verdict_key(scope, "t", run).selector
    }

    fn common_git_dir(&self) -> PathBuf {
        let out = fastgate_base::test_git::command(&self.root)
            .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .output()
            .unwrap();
        PathBuf::from(String::from_utf8(out.stdout).unwrap().trim())
    }
}

struct Fixture {
    _dirs: [tempfile::TempDir; 2],
    home: Home,
    main: Checkout,
}

impl Fixture {
    fn new() -> Self {
        let repo = tempfile::tempdir().unwrap();
        let root = fastgate_base::path::canonical(repo.path()).unwrap();
        for (name, text) in FILES {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            match name {
                "fastgate.toml" => {
                    fastgate_workspace::config::migrate::write_test_project(path, text)
                }
                _ => fs::write(path, text),
            }
            .unwrap();
        }
        git(&root, &["init", "-q"]);
        git(&root, &["add", "--", "."]);
        git(
            &root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "fixture",
            ],
        );
        let temp = tempfile::tempdir().unwrap();
        let home = Home::fixture(temp.path());
        Self {
            _dirs: [repo, temp],
            home,
            main: Checkout::open(root),
        }
    }

    fn store(&self) -> Results {
        let project = ProjectId::explicit("rust-key-tests").unwrap();
        Results::open_verdict(&self.home, &project).unwrap()
    }

    fn key(&self) -> String {
        self.main.key(&self.store(), RUSTC, "1")
    }

    /// Whether the change moves the target's key.
    fn moves(&self, change: impl FnOnce(&Checkout)) -> bool {
        let before = self.key();
        change(&self.main);
        before != self.key()
    }
}

const RUSTC: &str = "rustc 1.100.1 (fixture)\ncommit-hash: one\n";

#[test]
fn an_unchanged_tree_keys_alike_in_two_runs_and_two_checkouts() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let first = fixture.main.key(&store, RUSTC, "1");
    assert_eq!(first, fixture.main.key(&store, RUSTC, "1"));
    let elsewhere = tempfile::tempdir().unwrap();
    let other = fastgate_base::path::canonical(elsewhere.path())
        .unwrap()
        .join("second");
    git(
        &fixture.main.root,
        &["worktree", "add", "-q", "--detach", other.to_str().unwrap()],
    );
    let second = Checkout::open(other);
    assert_eq!(first, second.key(&store, RUSTC, "1"));
}

#[test]
fn a_source_file_of_the_tested_package_changes_the_key() {
    assert!(Fixture::new().moves(|c| c.write("a/src/lib.rs", "pub fn a() { }\n")));
}

#[test]
fn a_new_file_in_the_tested_package_changes_the_key() {
    assert!(Fixture::new().moves(|c| c.write("a/tests/new.rs", "#[test] fn t() {}\n")));
}

#[test]
fn a_dependency_source_file_changes_the_key() {
    assert!(Fixture::new().moves(|c| c.write("shared/src/lib.rs", "pub fn shared2() {}\n")));
}

#[test]
fn the_lockfile_changes_the_key() {
    assert!(Fixture::new().moves(|c| c.write("Cargo.lock", "version = 4\n# moved\n")));
}

#[test]
fn the_toolchain_file_changes_the_key() {
    assert!(Fixture::new().moves(|c| {
        c.write(
            "rust-toolchain.toml",
            "[toolchain]\nchannel = \"1.101.0\"\n",
        );
    }));
}

#[test]
fn the_compiler_report_changes_the_key() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let other = RUSTC.replace("commit-hash: one", "commit-hash: two");
    assert_ne!(
        fixture.main.key(&store, RUSTC, "1"),
        fixture.main.key(&store, &other, "1")
    );
}

#[test]
fn an_environment_value_changes_the_key() {
    let fixture = Fixture::new();
    let store = fixture.store();
    assert_ne!(
        fixture.main.key(&store, RUSTC, "1"),
        fixture.main.key(&store, RUSTC, "2")
    );
}

#[test]
fn a_declared_fixture_changes_the_key() {
    assert!(Fixture::new().moves(|c| c.write("fixtures/data.txt", "two\n")));
}

#[test]
fn a_folder_outside_the_checkout_is_refused() {
    let fixture = Fixture::new();
    let outside = tempfile::tempdir().unwrap();
    let folders = [outside.path().to_owned()];
    let derived = Derived {
        folders: &folders,
        files: &[],
    };
    let request = request_for_project(&fixture.main.project, &fixture.main.root, &[]);
    let refused = keyed(&request, &derived);
    assert!(refused.is_err());
}

#[test]
fn a_file_of_a_package_in_another_boundary_leaves_the_key() {
    assert!(!Fixture::new().moves(|c| c.write("b/src/lib.rs", "pub fn b2() {}\n")));
}

/// Adds a submodule at `at`, a repository of one source file.
fn submodule(fixture: &Fixture, at: &str) -> tempfile::TempDir {
    let module = tempfile::tempdir().unwrap();
    fs::create_dir_all(module.path().join("src")).unwrap();
    fs::write(
        module.path().join("Cargo.toml"),
        "[package]\nname = \"sub\"\n",
    )
    .unwrap();
    fs::write(module.path().join("src/lib.rs"), "pub fn sub() {}\n").unwrap();
    git(module.path(), &["init", "-q"]);
    git(module.path(), &["add", "--", "."]);
    git(
        module.path(),
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "module",
        ],
    );
    git(
        &fixture.main.root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            module.path().to_str().unwrap(),
            at,
        ],
    );
    module
}

/// The key over declared files alone, of a target whose language derived `folder`. No run asks for
/// it any more.
fn older(fixture: &Fixture, folder: &str) -> Result<Vec<InputStamp>, Unkeyable> {
    let folders = [fixture.main.root.join(folder)];
    let derived = Derived {
        folders: &folders,
        files: &[],
    };
    let request = request_for_project(&fixture.main.project, &fixture.main.root, &[]);
    declared_alone(&request, &derived, &look(&request).unwrap())
}

fn refusal(fixture: &Fixture, folder: &str) -> String {
    match older(fixture, folder) {
        Ok(_) => panic!("a folder whose files Git does not list was keyed"),
        Err(why) => why.0,
    }
}

#[test]
fn a_package_folder_that_is_a_submodule_is_refused() {
    let fixture = Fixture::new();
    let _module = submodule(&fixture, "sub");
    let why = refusal(&fixture, "sub");
    assert!(why.contains("nested Git repository"), "{why}");
}

#[test]
fn a_package_folder_that_holds_a_submodule_is_refused() {
    let fixture = Fixture::new();
    let _module = submodule(&fixture, "shared/vendored");
    let why = refusal(&fixture, "shared");
    assert!(why.contains("nested Git repository"), "{why}");
}

/// Git lists a submodule's own files like the rest.
#[test]
fn the_files_of_a_submodule_in_the_tested_package_change_the_key() {
    let fixture = Fixture::new();
    let _module = submodule(&fixture, "a/vendored");
    assert!(fixture.moves(|c| c.write("a/vendored/src/lib.rs", "pub fn sub2() {}\n")));
    assert!(fixture.moves(|c| c.write("a/vendored/src/new.rs", "\n")));
}

/// `a/pages` leads to `docs`, and `docs/more` on to `extra`.
#[cfg(unix)]
fn linked_folders(fixture: &Fixture) {
    use std::os::unix::fs::symlink;
    let root = &fixture.main.root;
    fixture.main.write("docs/page.md", "one\n");
    fixture.main.write("extra/deep.md", "one\n");
    fixture
        .main
        .write(".gitignore", "/docs/private\n/extra/clone\n");
    symlink("../docs", root.join("a/pages")).unwrap();
    symlink("../extra", root.join("docs/more")).unwrap();
}

#[cfg(unix)]
#[test]
fn a_file_behind_a_link_changes_the_key() {
    let fixture = Fixture::new();
    linked_folders(&fixture);
    assert!(fixture.moves(|c| c.write("docs/page.md", "two\n")));
    assert!(fixture.moves(|c| c.write("docs/new.md", "new\n")));
}

/// Only the key over declared files alone follows a second link inside the folder that the first
/// one leads to.
#[cfg(unix)]
#[test]
fn a_file_behind_one_link_or_two_changes_the_key() {
    let mut fixture = Fixture::new();
    linked_folders(&fixture);
    // Its walk of the globs refuses a link, so none may lie in the paths of the boundary.
    let root = fixture.main.root.clone();
    let config = CONFIG.replace("a/**", "a/src/**");
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    fixture.main = Checkout::open(root);
    let mut before = older(&fixture, "a").unwrap();
    for (path, text) in [
        ("docs/page.md", "two\n"),
        ("extra/deep.md", "two\n"),
        ("extra/new.md", "new\n"),
    ] {
        fixture.main.write(path, text);
        let now = older(&fixture, "a").unwrap();
        assert_ne!(now, before, "{path}");
        before = now;
    }
}

/// Only the files Git tracks or would add count behind a link, as in the package itself.
#[cfg(unix)]
#[test]
fn what_git_ignores_behind_a_link_neither_counts_nor_refuses() {
    let fixture = Fixture::new();
    linked_folders(&fixture);
    assert!(!fixture.moves(|c| {
        c.write("docs/private/credentials.json", "{}\n");
        c.write("extra/clone/lib.rs", "\n");
        git(&c.root.join("extra/clone"), &["init", "-q"]);
    }));
}

#[cfg(unix)]
#[test]
fn a_second_link_that_leaves_the_checkout_is_refused() {
    let fixture = Fixture::new();
    linked_folders(&fixture);
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), fixture.main.root.join("extra/out")).unwrap();
    let request = request_for_project(&fixture.main.project, &fixture.main.root, &[]);
    let why = keyed(&request, &Derived::default()).err().unwrap().0;
    assert!(why.contains("`extra/out` is a link to"), "{why}");
    assert!(why.contains("outside the checkout"), "{why}");
}

/// The stamps of the files beside the index, such as a compiler, save reading them again. They are
/// written only when one is new, so an unchanged run writes nothing.
#[test]
fn hints_are_written_once_and_read_by_the_next_run() {
    let fixture = Fixture::new();
    let (store, root) = (fixture.store(), &fixture.main.root);
    let tool = fixture.home.root().join("compiler");
    fs::write(&tool, "one").unwrap();
    let files = [tool.clone()];
    let collect = || {
        let request = request_for_project(&fixture.main.project, root, &[]);
        let derived = Derived {
            folders: &[],
            files: &files,
        };
        verdict(&request, &derived).unwrap()
    };
    let none = store.hints(root);
    assert!(none.is_empty());
    let keep = |known: &Hints| store.keep_hints(root, known, std::iter::once(&collect()));
    // A file that was written a moment ago gives no hint, because its time can hide the next edit.
    assert!(keep(&none).is_none());
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let kept = loop {
        if let Some(kept) = keep(&none) {
            break kept;
        }
        assert!(
            std::time::Instant::now() < until,
            "the compiler gave no hint"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let known = store.hints(root);
    assert_eq!(known.len(), kept.len());
    assert!(keep(&known).is_none());
}
