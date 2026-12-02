use super::*;
use rustix::{fs::inotify, io::Errno};
use std::mem::MaybeUninit;

mod dangling;
mod round_one;
mod workspace;

fn fixture(target: &str, cache: &str) -> Fixture {
    let mut fixture = Fixture::in_repo(checkout_fixture(), "", "default", Some("app/**/*.json"));
    let file = &fixture.project.file;
    let config = fs::read_to_string(file).unwrap();
    fs::write(
        file,
        format!(
            "{config}\nreads = [\"app/**/*.rs\", \"app/target/literal.rs\"]\n{target}\n{cache}"
        ),
    )
    .unwrap();
    fixture.project = load(&LoadOptions::files_only(Find::Upward(
        fixture.project.root.clone(),
    )))
    .unwrap();
    for path in [
        "app/target/literal.rs",
        "app/target/stale.rs",
        "app/nested/source/main.rs",
        "app/nested/source/main.json",
        "app/nested/ignored/download.rs",
        "app/nested/ignored/download.json",
        "app/nested/ignored/fixture/data.rs",
        "app/nested/ignored/other/data.rs",
        "app/nested/local.rs",
        "app/nested/global.json",
    ] {
        let file = fixture.project.root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "evidence").unwrap();
    }
    let root = &fixture.project.root;
    fs::write(root.join(".gitignore"), "/app/target/\n").unwrap();
    fs::write(root.join("app/nested/.gitignore"), "/ignored/\n").unwrap();
    fs::write(root.join(".git/info/exclude"), "/app/nested/local.rs\n").unwrap();
    fs::write(
        root.join(".git/local-excludes"),
        "/app/nested/global.json\n",
    )
    .unwrap();
    let global = root.join(".git/local-excludes");
    git(
        root,
        &["config", "core.excludesFile", global.to_str().unwrap()],
    );
    fixture
}

fn checkout_fixture() -> tempfile::TempDir {
    // Directory watches include opens from outside the test process. Keep these fixtures out of
    // the queued command's shared temporary tree, where runtime probes can walk them.
    let runtime = std::env::var_os("FG_TEST_RUNTIME").expect("the checkout sets a fixture runtime");
    let root = PathBuf::from(runtime).join("ignore-walk");
    fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(root).unwrap()
}

fn has(inputs: &[InputStamp], path: &str) -> bool {
    inputs.iter().any(|stamp| stamp.key().0 == Path::new(path))
}

#[test]
fn git_ignored_inputs_respect_nested_rules_and_literal_reads() {
    let fixture = fixture("", "");
    let inputs = fixture.run_inputs().unwrap();
    for path in [
        "app/target/literal.rs",
        "app/nested/source/main.rs",
        "app/nested/source/main.json",
    ] {
        assert!(has(&inputs, path), "{path}");
    }
    for path in [
        "app/target/stale.rs",
        "app/nested/ignored/download.rs",
        "app/nested/ignored/download.json",
        "app/nested/local.rs",
        "app/nested/global.json",
    ] {
        assert!(!has(&inputs, path), "{path}");
    }
}

#[test]
fn git_ignored_inputs_include_project_folders_and_target_globs() {
    let fixture = fixture(
        "include-ignored = [\"app/target/stal?.rs\"]",
        "[cache]\ninclude-ignored = [\"app/nested/ignored/fixture\"]",
    );
    let inputs = fixture.run_inputs().unwrap();
    assert!(has(&inputs, "app/target/stale.rs"));
    assert!(has(&inputs, "app/nested/ignored/fixture/data.rs"));
    assert!(!has(&inputs, "app/nested/ignored/other/data.rs"));
}

#[test]
fn git_ignored_inputs_can_be_enabled_or_disabled_by_a_target() {
    let project = fixture("", "[cache]\ngit-ignore = false");
    assert!(has(
        &project.run_inputs().unwrap(),
        "app/nested/ignored/download.rs"
    ));
    let target = fixture("git-ignore = false", "");
    assert!(has(
        &target.run_inputs().unwrap(),
        "app/nested/ignored/download.rs"
    ));
    let target = fixture("git-ignore = true", "[cache]\ngit-ignore = false");
    assert!(!has(
        &target.run_inputs().unwrap(),
        "app/nested/ignored/download.rs"
    ));
}

#[test]
fn git_ignored_inputs_do_not_open_a_pruned_directory() {
    let fixture = fixture("", "");
    let directory = fixture.project.root.join("app/nested/ignored");
    let watch =
        inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&watch, &directory, inotify::WatchFlags::OPEN).unwrap();
    fixture.run_inputs().unwrap();
    let mut buffer = [MaybeUninit::uninit(); 256];
    let mut events = inotify::Reader::new(watch, &mut buffer);
    let event = events.next();
    assert!(
        matches!(event, Err(Errno::WOULDBLOCK)),
        "unexpected inotify result for {directory:?}: {event:?}"
    );
}

#[test]
fn git_ignored_inputs_still_key_tracked_files_in_ignored_folders() {
    let fixture = fixture("", "");
    let source = "app/nested/ignored/download.rs";
    git(&fixture.project.root, &["add", "-f", "--", source]);
    let inputs = fixture.run_inputs().unwrap();
    assert!(has(&inputs, source));
    assert!(!has(&inputs, "app/nested/ignored/download.json"));
}

#[test]
fn git_ignored_dependency_store_links_name_the_store_and_the_fix() {
    let fixture = fixture("", "");
    let root = &fixture.project.root;
    fs::write(root.join(".gitignore"), "/app/node_modules/\n").unwrap();
    fs::write(root.join("bun.lock"), "locked").unwrap();
    let bin = root.join("app/node_modules/.bin");
    fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink("../../unkeyed/tool", bin.join("tool")).unwrap();
    let Err(error) = fixture.run_inputs() else {
        panic!("a broken package link supplied cache inputs");
    };
    assert!(
        error.0.contains("dependency store \"app/node_modules\""),
        "{error:?}"
    );
    assert!(error.0.contains("app/node_modules/.bin/tool"), "{error:?}");
    assert!(error.0.contains("frozen install"), "{error:?}");
}
