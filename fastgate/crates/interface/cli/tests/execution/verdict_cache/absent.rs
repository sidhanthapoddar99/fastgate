//! A missing literal read needs an unchanged parent during the command.
//! Writing inside another folder leaves that parent alone. An absent
//! tool on the search path still counts by its own name.

use super::*;

/// The fixture's search path behind `bin`, a folder outside the checkout.
fn search_behind(f: &mut Fixture, bin: &Path) {
    let folders = std::iter::once(bin.to_owned()).chain(std::env::split_paths(FIXTURE_PATH));
    f.search = std::env::join_paths(folders).unwrap();
}

/// The next run reuses the pass `first` stored.
fn next_reuses(f: &Fixture, first: &Value) {
    let next = f.assert_reused();
    let cache = &next["targets"][0]["cache"];
    assert_eq!(cache["origin"], first["run_id"], "{next}");
}

#[test]
fn a_build_inside_an_existing_folder_beside_absent_inputs_keeps_its_pass() {
    let f = Fixture::new();
    f.write(".gitignore", "/node_modules/\n/target/\n");
    fs::create_dir(f.root().join("target")).unwrap();
    assert!(!f.root().join("optional.in").exists());
    let first = f.run_held(|f| fs::create_dir_all(f.root().join("target/debug")).unwrap());
    assert!(stored(&first), "{first}");
    next_reuses(&f, &first);
}

#[test]
fn creating_a_sibling_can_hide_a_transient_read_in_the_same_parent() {
    let f = Fixture::new();
    f.write(".gitignore", "/node_modules/\n/target/\n");
    let first = f.run_held(|f| fs::create_dir_all(f.root().join("target/debug")).unwrap());
    assert!(!stored(&first), "{first}");
    assert!(
        first["targets"][0]["cache"]["why"]
            .as_str()
            .unwrap()
            .contains("a folder covered by a declared read changed during the command"),
        "{first}"
    );
    let second = f.run("one");
    assert_eq!(f.count(), 2, "{second}");
    assert!(stored(&second), "{second}");
    next_reuses(&f, &second);
}

#[test]
fn a_search_folder_that_gains_an_unrelated_file_during_the_run_keeps_its_pass() {
    let mut f = Fixture::new();
    let bin = tempfile::tempdir().unwrap();
    write_script(&bin.path().join("self-updating"), "#!/bin/sh\n");
    search_behind(&mut f, bin.path());
    let first = f.run_held(|_| fs::write(bin.path().join("unrelated"), "self-updated").unwrap());
    assert!(stored(&first), "{first}");
    next_reuses(&f, &first);
}

#[test]
fn an_absent_config_that_appears_between_runs_runs_fresh() {
    Fixture::new().changed("settings", |f| {
        let local = ".fastgate/local/fastgate.yaml";
        f.write(local, "checks: { env: { MORE: 'yes' } }\n");
    });
}

#[test]
fn a_tool_that_appears_earlier_on_the_search_path_runs_fresh() {
    let mut f = Fixture::new();
    let bin = tempfile::tempdir().unwrap();
    search_behind(&mut f, bin.path());
    f.changed("tools", |_| {
        std::os::unix::fs::symlink("/bin/sh", bin.path().join("sh")).unwrap();
    });
}

#[test]
fn an_absent_input_that_appears_during_the_run_stores_no_pass() {
    for (name, text) in [
        ("optional.in", "now present"),
        // A file new to a folder a glob lists is caught by listing the folder again.
        ("migrations/002.sql", "select 2;"),
    ] {
        let f = Fixture::new();
        let first = f.run_held(|f| f.write(name, text));
        assert!(!stored(&first), "{first}");
        let next = f.run("one");
        assert_eq!(f.count(), 2, "{name}: {next}");
        assert_eq!(next["targets"][0]["cache"]["state"], "fresh", "{next}");
    }
}

/// No key names a folder that nobody may search, so only the search after the run sees that it opened.
#[test]
fn a_search_folder_that_opens_during_the_run_stores_no_pass() {
    use std::os::unix::fs::PermissionsExt;
    let mut f = Fixture::new();
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink("/bin/sh", bin.join("sh")).unwrap();
    let mode = |mode| fs::set_permissions(&bin, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o000);
    if fs::symlink_metadata(bin.join("sh")).is_ok() {
        return; // The account may search every folder, so none is closed to it.
    }
    search_behind(&mut f, &bin);
    let first = f.run_held(|_| mode(0o755));
    assert!(!stored(&first), "{first}");
    let next = f.run("one");
    assert_eq!(f.count(), 2, "{next}");
}

#[test]
fn agents_share_passes_until_their_folder_supplies_a_known_program() {
    let mut f = Fixture::new();
    f.prime();
    let bin = f.sample.home.path().join(".claude/guard");
    fs::create_dir_all(&bin).unwrap();
    write_script(&bin.join("rm"), "#!/bin/sh\nexit 1\n");
    search_behind(&mut f, &bin);
    f.assert_reused();
    let sh = bin.join("sh");
    for version in ["one", "two"] {
        write_script(
            &sh,
            &format!("#!/bin/sh\n# {version}\nexec /bin/sh \"$@\"\n"),
        );
        fresh_then_reused(&f);
    }
    // A shim keeps its own path while the program it selects changes.
    for version in ["first", "second"] {
        fs::remove_file(&sh).unwrap();
        let tool = bin.join(version);
        write_script(&tool, "#!/bin/sh\nexec /bin/sh \"$@\"\n");
        std::os::unix::fs::symlink(&tool, &sh).unwrap();
        fresh_then_reused(&f);
    }
}

fn fresh_then_reused(f: &Fixture) {
    let before = f.count();
    let report = f.run("one");
    assert_eq!(f.count(), before + 1, "{report}");
    f.assert_reused();
}
