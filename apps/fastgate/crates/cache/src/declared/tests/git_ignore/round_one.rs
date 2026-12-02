use super::*;
use rustix::{fs::inotify, io::Errno};
use std::{mem::MaybeUninit, os::unix::fs::symlink};

fn project(config: &str, ignored: &str) -> Fixture {
    let mut fixture = Fixture::in_repo(checkout_fixture(), "", "default", None);
    fs::write(&fixture.project.file, config).unwrap();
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
[target.t]
runner = 'command'
command = ['/bin/sh', 'app/test.js']
cache-inputs = 'declared'
owns = ['app/*.js']

[target.unit]
runner = 'command'
command = ['/bin/true']
owns = ['packages/**']
"#;

fn consumer(config: &str, destination: &Path) -> Fixture {
    let fixture = project(config, "/app/node_modules/\n");
    let root = &fixture.project.root;
    write(root, "bun.lock", "locked");
    write(root, "app/test.js", "import 'ui'");
    fs::create_dir_all(root.join("app/node_modules")).unwrap();
    symlink(destination, root.join("app/node_modules/ui")).unwrap();
    fixture
}

fn assert_miss_after_edit(fixture: &Fixture, path: &str, text: &str) {
    prime_run(fixture);
    write(&fixture.project.root, path, text);
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Miss(_)
    ));
}

#[test]
fn round_one_narrow_owner_glob_keys_the_linked_package() {
    let fixture = consumer(CONSUMER, Path::new("../../packages/ui"));
    write(
        &fixture.project.root,
        "packages/ui/index.js",
        "export default 1",
    );
    assert_miss_after_edit(&fixture, "packages/ui/index.js", "export default 2");
}

#[test]
fn round_one_narrow_owner_glob_refuses_an_external_package() {
    let external = tempfile::tempdir().unwrap();
    write(external.path(), "index.js", "export default 1");
    let fixture = consumer(CONSUMER, external.path());
    assert!(fixture.run_inputs().err().unwrap().0.contains("outside"));
}

#[test]
fn round_one_literal_glob_prefix_inside_an_ignored_store_refuses_external_package() {
    let config = CONSUMER.replace(
        "owns = ['app/*.js']",
        "reads = ['runtime/node_modules/pkg/*.json']",
    );
    let fixture = project(&config, "/runtime/\n");
    let root = &fixture.project.root;
    let external = tempfile::tempdir().unwrap();
    write(external.path(), "version.json", "1");
    write(root, "bun.lock", "locked");
    fs::create_dir_all(root.join("runtime/node_modules")).unwrap();
    symlink(external.path(), root.join("runtime/node_modules/pkg")).unwrap();
    let why = fixture.run_inputs().err().unwrap().0;
    assert!(
        why.contains("dependency store \"runtime/node_modules\""),
        "{why}"
    );
}

#[test]
fn round_one_ignored_working_directory_cannot_reuse_a_changed_script() {
    let fixture = project(
        &CONSUMER
            .replace("'/bin/sh', 'app/test.js'", "'/bin/sh', 'test.sh'")
            .replace(
                "owns = ['app/*.js']",
                "owns = ['app/**']\ncwd = 'app/build/suite'",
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
fn a_legacy_suite_keeps_the_working_directory_owned_on_behalf_of_a_covered_command() {
    let config = CONSUMER
        .replace("owns = ['app/*.js']", "owns = ['app/**']")
        .replace(
            "command = ['/bin/true']\nowns = ['packages/**']",
            "command = ['/bin/sh', 'test.sh']\ncwd = 'app/build/suite'\ncovered-by = ['t']",
        )
        + "\n[cache]\ngit-ignore = false\n";
    let fixture = project(&config, "/app/build/\n");
    let root = &fixture.project.root;
    let script = "app/build/suite/test.sh";
    write(root, script, "exit 0");
    let working_dirs = [root.join("app/build/suite")];
    let request = Request {
        protected_dirs: &working_dirs,
        ..fixture.request(root, &[])
    };
    let snapshot = || collect_run(&request, &[], deadline(), &[], None).unwrap();
    let before = snapshot();
    assert!(has(before.stamps(), script));
    write(root, script, "exit 1");
    assert_ne!(before.stamps(), snapshot().stamps());
}

#[test]
fn round_one_legacy_covered_unit_cannot_cancel_the_suites_include() {
    let fixture = project(
        &CONSUMER
            .replace(
                "owns = ['app/*.js']",
                "owns = ['app/**']\ninclude-ignored = ['app/build']",
            )
            .replace(
                "owns = ['packages/**']",
                "covered-by = ['t']\ngit-ignore = false",
            ),
        "/app/build/\n",
    );
    write(&fixture.project.root, "app/build/expected.txt", "before");
    assert_miss_after_edit(&fixture, "app/build/expected.txt", "after");
}

#[test]
fn round_one_equivalent_live_link_spelling_invalidates_a_pass() {
    let config = CONSUMER.replace("owns = ['app/*.js']", "owns = ['app/**']");
    let fixture = consumer(&config, Path::new("../../packages/ui"));
    write(&fixture.project.root, "packages/ui/index.js", "stable");
    prime_run(&fixture);
    let link = fixture.project.root.join("app/node_modules/ui");
    fs::remove_file(&link).unwrap();
    symlink("../../packages/./ui", link).unwrap();
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Miss(_)
    ));
}

#[test]
fn round_one_transient_dangling_target_cannot_publish_a_pass() {
    let fixture = project(
        &CONSUMER.replace("owns = ['app/*.js']", "owns = ['app/**']"),
        "/app/node_modules/\n",
    );
    let root = &fixture.project.root;
    write(root, "bun.lock", "locked");
    let store = root.join("app/node_modules");
    fs::create_dir_all(store.join(".bin")).unwrap();
    fs::create_dir(store.join("pkg")).unwrap();
    symlink("../pkg/generated.js", store.join(".bin/tool")).unwrap();
    let before = fixture.run_input_snapshot().unwrap();
    write(&store, "pkg/generated.js", "available during the command");
    assert!(store.join(".bin/tool").exists());
    fs::remove_file(store.join("pkg/generated.js")).unwrap();
    let after = fixture.run_input_snapshot().unwrap();
    assert_eq!(before.stamps(), after.stamps());
    assert!(before.verify_unchanged(&after).is_err());
}

#[test]
fn round_one_unignored_private_workspace_entry_refuses_without_opening_it() {
    let config = CONSUMER.replace("owns = ['app/*.js']", "owns = ['app/**']");
    let fixture = consumer(&config, Path::new("../../packages/ui"));
    let root = &fixture.project.root;
    write(root, "packages/ui/index.js", "stable");
    prime_run(&fixture);
    let private = "packages/ui/.env.local";
    write(root, private, "test fixture");
    let watch = watch_open(&root.join(private));
    let result = fixture.run_inputs();
    assert_unopened(watch);
    assert!(result.err().unwrap().0.contains("private"));

    write(root, "packages/ui/.gitignore", "/.env.local\n");
    let watch = watch_open(&root.join(private));
    fixture.run_inputs().unwrap();
    assert_unopened(watch);
}

#[test]
fn round_one_never_opens_an_initialized_submodules_ignored_directory() {
    let config = CONSUMER.replace("owns = ['app/*.js']", "reads = ['vendor/widget/**/*.rs']");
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
        "owns = ['app/*.js']",
        "reads = ['generated/*.json']\ninclude-ignored = ['generated/keep.json']",
    );
    let fixture = project(&config, "/generated/\n");
    write(&fixture.project.root, "generated/keep.json", "1");
    write(&fixture.project.root, "generated/other.json", "2");
    let inputs = fixture.run_inputs().unwrap();
    assert!(has(&inputs, "generated/keep.json"));
    assert!(!has(&inputs, "generated/other.json"));
    let hints = super::super::super::ignored_hints(&fixture.project).unwrap();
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
