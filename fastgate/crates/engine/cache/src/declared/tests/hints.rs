//! The hints of `fastgate check` about ignored files that a target's globs match.

use super::*;
use std::os::unix::fs::symlink;

fn checkout_fixture() -> tempfile::TempDir {
    // Directory watches include opens from outside the test process. Keep these fixtures out of
    // the queued command's shared temporary tree, where runtime probes can walk them.
    let runtime = std::env::var_os("FG_TEST_RUNTIME").expect("the checkout sets a fixture runtime");
    let root = PathBuf::from(runtime).join("ignore-walk");
    fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(root).unwrap()
}

/// A project with this one-file config, because only that form has `cache-inputs`.
fn project(config: &str, ignored: &str) -> Fixture {
    let mut fixture = Fixture::in_repo(checkout_fixture(), "", "always", None);
    let root = &fixture.project.root;
    fs::remove_dir_all(root.join(".fastgate")).unwrap();
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    fs::write(root.join(".gitignore"), ignored).unwrap();
    fixture.project = load(&LoadOptions::files_only(Find::Upward(
        fixture.project.root.clone(),
    )))
    .unwrap();
    fixture
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

const CONSUMER: &str = r#"
[boundary.cases]
paths = ['app/*.js']
[boundary.libraries]
paths = ['packages/**']
[target.t]
boundary = 'cases'
runner = 'command'
command = ['/bin/sh', 'app/test.js']
cache-inputs = 'declared'

[target.unit]
boundary = 'libraries'
runner = 'command'
command = ['/bin/true']
"#;

#[cfg(target_os = "linux")]
#[test]
fn round_one_unignored_private_workspace_entry_stops_the_hints_without_opening_it() {
    let config = CONSUMER.replace("paths = ['app/*.js']", "paths = ['app/**']");
    let fixture = project(&config, "/app/node_modules/\n");
    let root = &fixture.project.root;
    write(root, "app/test.js", "import 'ui'");
    fs::create_dir_all(root.join("app/node_modules")).unwrap();
    symlink("../../packages/ui", root.join("app/node_modules/ui")).unwrap();
    write(root, "packages/ui/index.js", "stable");
    let private = "packages/ui/.env.local";
    write(root, private, "test fixture");
    let hints = || {
        let watch = watch_open(&root.join(private));
        let hints = ignored_hints(&fixture.project, |_| true).unwrap();
        assert_unopened(watch);
        hints
    };
    let incomplete = "some linked workspace inputs could not be listed";
    assert_eq!(hints(), [incomplete]);

    write(root, "packages/ui/.gitignore", "/.env.local\n");
    assert!(!hints().iter().any(|hint| hint == incomplete));
}

#[test]
fn round_one_check_reports_siblings_skipped_by_a_partial_override() {
    let config = CONSUMER.replace(
        "paths = ['app/*.js']",
        "paths = ['app/*.js', 'generated/*.json']",
    );
    let mut fixture = project(&config, "/generated/\n");
    ignore(&mut fixture, ".fastignore", "!/generated/keep.json");
    write(&fixture.project.root, "generated/keep.json", "1");
    write(&fixture.project.root, "generated/other.json", "2");
    let hints = ignored_hints(&fixture.project, |_| true).unwrap();
    assert!(
        hints.iter().any(|hint| {
            hint.contains("remaining Git-ignored entries") && hint.contains("generated/")
        }),
        "{hints:?}"
    );
}

#[cfg(target_os = "linux")]
fn watch_open(path: &Path) -> std::os::fd::OwnedFd {
    use rustix::fs::inotify;
    let watch =
        inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&watch, path, inotify::WatchFlags::OPEN).unwrap();
    watch
}

#[cfg(target_os = "linux")]
fn assert_unopened(watch: std::os::fd::OwnedFd) {
    use rustix::{fs::inotify, io::Errno};
    let mut buffer = [std::mem::MaybeUninit::uninit(); 256];
    let mut events = inotify::Reader::new(watch, &mut buffer);
    assert!(matches!(events.next(), Err(Errno::WOULDBLOCK)));
}

const ROOT: &str = "packages/workspace";

fn linked(rules: &str) -> Fixture {
    let consumer = "[[rule]]\npaths = ['consumer/**']\nowner = 't'\n";
    let mut fixture = project(&format!("{CONSUMER}\n{consumer}"), "");
    ignore(&mut fixture, ".fastignore", rules);
    let root = &fixture.project.root;
    fs::write(
        root.join(".gitignore"),
        "/consumer/node_modules/\n/packages/workspace/generated/\n",
    )
    .unwrap();
    fs::create_dir_all(root.join(ROOT).join("generated")).unwrap();
    fs::create_dir_all(root.join("consumer/node_modules")).unwrap();
    fs::write(root.join(ROOT).join("generated/build.js"), "built").unwrap();
    // A broken link, or one that leaves the checkout, leads to no input.
    for (target, name) in [
        ("../../packages/workspace", "workspace"),
        ("missing", "broken"),
        ("/usr", "outside"),
    ] {
        symlink(target, root.join("consumer/node_modules").join(name)).unwrap();
    }
    fixture
}

#[test]
fn check_lists_ignored_output_reachable_only_through_a_workspace_link() {
    let hints = |rules| {
        let mut hints = ignored_hints(&linked(rules).project, |_| true).unwrap();
        hints.retain(|hint| !hint.starts_with("declared input globs"));
        hints
    };
    let skipped = hints("");
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    let hint = &skipped[0];
    assert!(
        hint.starts_with(
            "linked workspace inputs skip Git-ignored \"packages/workspace/generated/\""
        ),
        "{hint}"
    );
    assert!(hint.contains("`/packages/workspace/generated`"), "{hint}");
    assert!(hint.contains("`!/packages/workspace/generated`"), "{hint}");
    assert!(hints("/packages/workspace/generated/").is_empty());
    let included = hints("!/packages/workspace/generated/");
    assert!(included.is_empty(), "{included:?}");
}
