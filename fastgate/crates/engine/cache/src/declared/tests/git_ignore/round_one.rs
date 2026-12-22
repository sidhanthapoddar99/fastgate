use super::*;
use rustix::{fs::inotify, io::Errno};
use std::{mem::MaybeUninit, os::unix::fs::symlink};

fn project(config: &str, ignored: &str) -> Fixture {
    let mut fixture = Fixture::in_repo(checkout_fixture(), "", "default", None);
    fastgate_workspace::config::migrate::write_test_project(&fixture.project.file, config).unwrap();
    fs::write(fixture.project.root.join(".gitignore"), ignored).unwrap();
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

fn consumer(config: &str, destination: &Path) -> Fixture {
    let fixture = project(config, "/app/node_modules/\n");
    let root = &fixture.project.root;
    write(root, "app/test.js", "import 'ui'");
    fs::create_dir_all(root.join("app/node_modules")).unwrap();
    symlink(destination, root.join("app/node_modules/ui")).unwrap();
    fixture
}

fn assert_miss_after_edit(fixture: &Fixture, path: &str, text: &str) {
    let passed = prime_run(fixture);
    write(&fixture.project.root, path, text);
    assert!(misses(fixture, &passed));
}

#[test]
fn round_one_ignored_working_directory_cannot_reuse_a_changed_script() {
    let fixture = project(
        &CONSUMER
            .replace("'/bin/sh', 'app/test.js'", "'/bin/sh', 'test.sh'")
            .replace(
                "paths = ['app/*.js']",
                "paths = ['app/**']\ncwd = 'app/build/suite'",
            ),
        "/app/build/\n",
    );
    let script = "app/build/suite/test.sh";
    write(&fixture.project.root, script, "exit 0");
    if let Err(why) = fixture.run_inputs() {
        assert!(why.0.contains("working directory"), "{why:?}");
    } else {
        assert_miss_after_edit(&fixture, script, "exit 1");
    }
}

#[test]
fn round_one_unignored_private_workspace_entry_stops_the_hints_without_opening_it() {
    let config = CONSUMER.replace("paths = ['app/*.js']", "paths = ['app/**']");
    let fixture = consumer(&config, Path::new("../../packages/ui"));
    let root = &fixture.project.root;
    write(root, "packages/ui/index.js", "stable");
    let private = "packages/ui/.env.local";
    write(root, private, "test fixture");
    let hints = || {
        let watch = watch_open(&root.join(private));
        let hints = super::super::super::ignored_hints(&fixture.project, |_| true).unwrap();
        assert_unopened(watch);
        hints
    };
    let incomplete = "some linked workspace inputs could not be listed";
    assert_eq!(hints(), [incomplete]);

    write(root, "packages/ui/.gitignore", "/.env.local\n");
    assert!(!hints().iter().any(|hint| hint == incomplete));
}

#[test]
fn round_one_never_opens_an_initialized_submodules_ignored_directory() {
    let config = CONSUMER.replace(
        "paths = ['app/*.js']",
        "paths = ['app/*.js']\nreads = ['vendor/widget/**/*.rs']",
    );
    let fixture = project(&config, "");
    let root = &fixture.project.root;
    let source = tempfile::tempdir().unwrap();
    let source = source.path();
    git(source, &["init", "-q"]);
    write(source, ".gitignore", "build/\n");
    write(source, "source.rs", "pub struct Source;");
    git(source, &["add", "."]);
    git(
        source,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "source",
        ],
    );
    git(
        root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            source.to_str().unwrap(),
            "vendor/widget",
        ],
    );
    write(root, "vendor/widget/build/output.rs", "pub struct Build;");
    let watch = watch_open(&root.join("vendor/widget/build"));
    let result = fixture.run_inputs();
    assert_unopened(watch);
    match result {
        Ok(inputs) => assert!(!has(&inputs, "vendor/widget/build/output.rs")),
        Err(why) => assert!(why.0.contains("nested Git repository"), "{why:?}"),
    }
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
    let hints = super::super::super::ignored_hints(&fixture.project, |_| true).unwrap();
    assert!(
        hints.iter().any(|hint| {
            hint.contains("remaining Git-ignored entries") && hint.contains("generated/")
        }),
        "{hints:?}"
    );
}

fn watch_open(path: &Path) -> std::os::fd::OwnedFd {
    let watch =
        inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&watch, path, inotify::WatchFlags::OPEN).unwrap();
    watch
}

fn assert_unopened(watch: std::os::fd::OwnedFd) {
    let mut buffer = [MaybeUninit::uninit(); 256];
    let mut events = inotify::Reader::new(watch, &mut buffer);
    assert!(matches!(events.next(), Err(Errno::WOULDBLOCK)));
}
