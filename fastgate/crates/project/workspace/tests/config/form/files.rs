//! Which files are the config: where the project is found, what a file of an older fastgate does,
//! and a file that cannot be read.

use super::{MAIN, Project, texts, write};
use fastgate_diag::{Diagnostic, Severity};
use fastgate_workspace::config::{Find, LoadOptions, Loaded, load};
use std::path::Path;

const OLD: &str = "fastgate.toml";
const ALL: &str = ".fastgate/boundaries/all.yaml";
const ONE_CHECK: &str = "paths: [\"**\"]\ncustom: { t: { type: test, run: [\"true\"] } }\n";

fn project() -> Project {
    Project::new(&[(ALL, ONE_CHECK)])
}

/// A folder with these files and no config of its own.
fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().expect("a folder");
    write(folder.path(), files);
    folder
}

fn read(find: Find) -> Result<Loaded, Vec<Diagnostic>> {
    load(&LoadOptions::files_only(find))
}

/// The only fault, as its code and its text.
fn only(read: Result<Loaded, Vec<Diagnostic>>, what: &str) -> (&'static str, String) {
    let faults = read.map(|_| ()).expect_err(what);
    assert_eq!(faults.len(), 1, "{what}: {faults:?}");
    (faults[0].code.id, faults[0].cause.clone())
}

/// It stops the look for a project too, so that no config further up stands for this one.
#[test]
fn an_old_project_file_alone_is_one_fault_with_the_version_that_can_convert_it() {
    let above = project();
    let root = above.root.path().join("inner");
    // Nothing reads the file, so what it holds makes no difference.
    write(&root, &[(OLD, "= [\n"), ("src/deep/.keep", "")]);
    for find in [
        Find::Upward(root.clone()),
        Find::Upward(root.join("src/deep")),
        Find::File(root.join(OLD)),
    ] {
        let faults = read(find.clone())
            .map(|_| ())
            .expect_err("an old file alone");
        assert_eq!(faults.len(), 1, "{find:?}: {faults:?}");
        let fault = &faults[0];
        assert_eq!((fault.code.id, fault.severity), ("FG2057", Severity::Error));
        for says in ["0.9.0", "fastgate config migrate"] {
            assert!(fault.cause.contains(says), "{}", fault.cause);
        }
        let at = fault.location.as_ref().expect("a place");
        assert!(at.file.ends_with("inner/fastgate.toml"), "{at:?}");
    }
}

#[test]
fn old_files_beside_the_new_ones_change_nothing() {
    let without = project().loaded();
    let old = "= [\n";
    let with = Project::new(&[
        (ALL, ONE_CHECK),
        (OLD, old),
        ("fastgate.local.toml", old),
        ("fastgate.extra.json", "{"),
        (".fastgate/reads.toml", old),
        (".fastgate/skip.toml", old),
        (".fastgate/boundaries/api.toml", old),
        (".fastgate/local/me.toml", old),
    ]);
    let with = with.loaded();
    assert_eq!(with.warnings, []);
    assert_eq!(with.config.model, without.config.model);
    assert!(with.config_files().all(|file| !file.ends_with(OLD)));
}

#[test]
fn the_project_is_found_from_a_folder_below_it() {
    let project = project();
    let root = project.root.path();
    write(root, &[("apps/x/.keep", "")]);
    let resolved = std::fs::canonicalize(root).expect("resolves");
    for find in [
        Find::Upward(root.join("apps/x")),
        Find::File(root.join(MAIN)),
    ] {
        assert_eq!(read(find).expect("loads").root, resolved);
    }
}

#[test]
fn no_project_and_a_start_that_is_not_there_are_faults_of_their_own() {
    let none = folder(&[(".git/HEAD", "")]);
    let (code, _) = only(read(Find::Upward(none.path().into())), "no config");
    assert_eq!(code, "FG2001");
    let gone = none.path().join("gone");
    let (code, why) = only(read(Find::Upward(gone)), "no folder");
    assert_eq!(code, "FG2002");
    assert!(why.contains("gone"), "{why}");
}

/// A checkout inside another one is a project of its own.
#[test]
fn the_look_for_a_project_stops_at_the_checkout_root() {
    for git in [".git/HEAD", ".git"] {
        let above = project();
        let root = above.root.path();
        write(&root.join("inner"), &[(git, ""), ("src/.keep", "")]);
        let (code, why) = only(read(Find::Upward(root.join("inner/src"))), git);
        assert_eq!(code, "FG2001", "{git}");
        assert!(why.contains("checkout root"), "{why}");
        // `--config` still reaches any file.
        assert!(read(Find::File(root.join(MAIN))).is_ok());
    }
}

/// A config is read whole or not at all.
#[test]
fn a_file_past_the_size_cap_is_a_fault_that_names_it() {
    let long = format!("{ONE_CHECK}# {}\n", "x".repeat(8 << 20));
    let faults = Project::new(&[(ALL, &long)]).faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    for says in ["all.yaml", "larger than 8 MiB"] {
        assert!(faults[0].contains(says), "{faults:?}");
    }
}

/// A file that cannot be read never hides the mistake in another one.
#[test]
fn one_load_tells_the_faults_of_every_file() {
    let project = Project::new(&[
        (MAIN, "checks: { limit: soon }\n"),
        (ALL, "paths: [\"**\"\n"),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\nuess: []\n",
        ),
        (
            ".fastgate/local/fastgate.yaml",
            "checks: { case-limit: soon }\n",
        ),
        (".fastgate/languages/python.yaml", "case-limit: soon\n"),
    ]);
    let project = project.home(&[("fastgate.yaml", "checks: { limit: soon }\n")]);
    let faults = project.faults();
    let count = |says: &str| faults.iter().filter(|fault| fault.contains(says)).count();
    assert_eq!(count("`soon` is not a duration"), 4, "{faults:#?}");
    for file in [
        ".fastgate/fastgate.yaml:1:",
        "local/fastgate.yaml:1:",
        "python.yaml:1:",
        "all.yaml:",
        "api.yaml:2:",
    ] {
        assert!(count(file) > 0, "{file}: {faults:#?}");
    }
}

/// A link that leads nowhere is never taken for a file that is not there.
#[cfg(unix)]
#[test]
fn a_link_that_leads_nowhere_is_a_fault_wherever_a_file_may_be_missing() {
    use std::os::unix::fs::symlink;
    let above = project();
    let inner = above.root.path().join("inner");
    write(&inner, &[(".fastgate/.gitignore", "")]);
    symlink("gone.yaml", inner.join(MAIN)).expect("a link");
    let (code, why) = only(read(Find::Upward(inner)), "the project's file");
    assert_eq!(code, "FG2002");
    assert!(why.contains("leads nowhere"), "{why}");

    let project = project();
    symlink("gone.yaml", project.home.path().join("fastgate.yaml")).expect("a link");
    let (code, why) = only(project.load(), "the home's file");
    assert_eq!(code, "FG2002");
    assert!(why.contains("leads nowhere"), "{why}");
}

/// Git, the store and the build tools all name the checkout by its resolved folder.
#[cfg(unix)]
#[test]
fn a_project_reached_through_a_link_has_its_resolved_root() {
    let outer = folder(&[]);
    let real = outer.path().join("real/shop");
    write(&real, &[(MAIN, ""), (ALL, ONE_CHECK), ("sub/.keep", "")]);
    std::os::unix::fs::symlink("real", outer.path().join("link")).expect("a link");
    let resolved = std::fs::canonicalize(&real).expect("resolves");
    let linked = outer.path().join("link/shop");
    for find in [
        Find::File(linked.join(MAIN)),
        Find::Upward(linked.join("sub")),
    ] {
        assert_eq!(read(find).expect("loads").root, resolved);
    }
}

/// Opening one would wait for a writer that never comes.
#[cfg(unix)]
#[test]
fn a_pipe_in_the_place_of_a_file_is_refused_at_once() {
    let project = project();
    let pipe = project.root.path().join(".fastgate/skip.yaml");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.expect("mkfifo").success());
    let faults = project.faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    for says in ["skip.yaml", "regular configuration file"] {
        assert!(faults[0].contains(says), "{faults:?}");
    }
}

/// The folder that `--config-dir` or its variable names has the settings of this computer. What
/// stays free on the machine still comes from the home, because every run shares it.
#[test]
fn the_settings_of_the_computer_move_and_what_stays_free_does_not() {
    use fastgate_workspace::config::{FlagValue, show};
    let project = project().home(&[(
        "fastgate.yaml",
        "checks: { case-limit: 5s }\nreserve: { cpu: 2 }\n",
    )]);
    let root = project.root.path();
    write(
        root,
        &[
            ("three/fastgate.yaml", "checks: { case-limit: 3s }\n"),
            ("four/fastgate.yaml", "checks: { case-limit: 4s }\n"),
        ],
    );
    let load = |env: Option<&str>, flag: Option<&str>| {
        let env = env.map(|folder| ("FASTGATE_CONFIG_DIR".to_owned(), folder.to_owned()));
        let flags = flag.map(|folder| FlagValue::option("config-dir", folder));
        load(&LoadOptions {
            env: env.into_iter().collect(),
            flags: flags.into_iter().collect(),
            ..project.options()
        })
    };
    for (env, flag, folder, limit) in [
        (Some("three"), Some("four"), "four", "4s"),
        (Some("three"), None, "three", "3s"),
        (None, None, "", "5s"),
    ] {
        let loaded = load(env, flag).unwrap_or_else(|faults| panic!("{:?}", texts(&faults)));
        let chosen = loaded.machine_folder.as_ref().expect("a folder");
        let is_home = chosen.path == project.home.path();
        assert!(
            is_home == folder.is_empty() && chosen.path.ends_with(folder),
            "{chosen:?}"
        );
        let rows = show::set_values(&loaded);
        let value = |key: &str| {
            let row = rows.iter().find(|row| row.key == key);
            row.expect(key).value.clone()
        };
        assert_eq!(value("checks.case-limit"), limit, "{folder}");
        assert_eq!(value("reserve.cpu"), 2, "{folder}");
    }
    let (code, why) = only(load(None, Some("missing")), "no such folder");
    assert_eq!(code, "FG2027");
    assert!(why.contains("missing"), "{why}");
}

/// What `--config` names is never looked for elsewhere.
#[test]
fn a_named_file_that_is_not_there_is_a_fault() {
    let gone = Path::new("/no/such/folder").join(MAIN);
    let (code, why) = only(read(Find::File(gone)), "no file");
    assert_eq!(code, "FG2001");
    assert!(why.contains("is not a file"), "{why}");
}
