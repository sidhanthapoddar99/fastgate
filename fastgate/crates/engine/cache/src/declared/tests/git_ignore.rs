use super::*;

#[cfg(target_os = "linux")]
mod round_one;
#[cfg(unix)]
mod workspace;

fn fixture(target: &str, cache: &str) -> Fixture {
    with_reads(target, cache, &["app/target/literal.rs"])
}

fn with_reads(target: &str, cache: &str, reads: &[&str]) -> Fixture {
    let mut fixture = Fixture::in_repo(
        checkout_fixture(),
        "",
        "default",
        Some("app/**/*.{rs,json}"),
    );
    let file = &fixture.project.file;
    let config = &fixture.config;
    fastgate_workspace::config::migrate::write_test_project(
        file,
        format!("{config}\nreads = {reads:?}\n{target}\n{cache}"),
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
    let mut fixture = with_reads("", "", &["app/target/stal?.rs"]);
    ignore(&mut fixture, "app/nested/.fastignore", "!/ignored/fixture/");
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
fn git_ignored_inputs_still_key_tracked_files_in_ignored_folders() {
    let fixture = fixture("", "");
    let source = "app/nested/ignored/download.rs";
    git(&fixture.project.root, &["add", "-f", "--", source]);
    let inputs = fixture.run_inputs().unwrap();
    assert!(has(&inputs, source));
    assert!(!has(&inputs, "app/nested/ignored/download.json"));
}

#[test]
fn fastignore_excludes_tracked_paths_and_explicit_reads_override_both_ignores() {
    let mut fixture = with_reads("", "", &["app/target/literal.rs", "app/target/stal?.rs"]);
    let source = "app/nested/source/main.rs";
    git(&fixture.project.root, &["add", "--", source]);
    ignore(
        &mut fixture,
        ".fastignore",
        "/app/target/\n/app/nested/source/*\n!/app/nested/source/main.json",
    );
    let inputs = fixture.run_inputs().unwrap();
    assert!(!has(&inputs, source));
    assert!(has(&inputs, "app/nested/source/main.json"));
    assert!(has(&inputs, "app/target/literal.rs"));
    assert!(has(&inputs, "app/target/stale.rs"));
}

#[test]
fn fastignore_can_restore_one_file_under_a_default_exclusion() {
    for git_ignore in [true, false] {
        let mut fixture = with_reads(&format!("git-ignore = {git_ignore}"), "", &[]);
        ignore(&mut fixture, ".fastignore", "!/app/target/stale.rs");
        let inputs = fixture.run_inputs().unwrap();
        assert!(
            has(&inputs, "app/target/stale.rs"),
            "git-ignore = {git_ignore}"
        );
        assert!(
            !has(&inputs, "app/target/literal.rs"),
            "git-ignore = {git_ignore}"
        );
    }
}

#[test]
fn fastignore_restoring_a_default_folder_keeps_its_children_except_later_exclusions() {
    for git_ignore in [true, false] {
        let mut fixture = with_reads(&format!("git-ignore = {git_ignore}"), "", &[]);
        ignore(
            &mut fixture,
            "app/.fastignore",
            "!/target/\n/target/stale.rs",
        );
        let inputs = fixture.run_inputs().unwrap();
        assert!(
            has(&inputs, "app/target/literal.rs"),
            "git-ignore = {git_ignore}"
        );
        assert!(
            !has(&inputs, "app/target/stale.rs"),
            "git-ignore = {git_ignore}"
        );
    }
}
