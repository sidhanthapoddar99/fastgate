use super::*;
use crate::config::migrate::{Find, MigrateOptions, migrate_project};
use std::fs;

fn migrate(root: &Path) -> Result<()> {
    let options = MigrateOptions {
        version: Some("0.4.0"),
        ..Default::default()
    };
    let which = Find::File(root.join("fastgate.toml"));
    migrate_project(&which, None, None, options).map(|_| ())
}

#[test]
fn conflicting_ignore_files_leave_every_file_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join(".fastgate")).unwrap();
    let files = [
        ("fastgate.toml", "[cache]\nexclude = ['logs']\n"),
        (OLD_FASTIGNORE, "# old\n/.local\n"),
        (FASTIGNORE, "# ours\n/tmp\n"),
    ];
    for (name, text) in files {
        fs::write(root.join(name), text).unwrap();
    }
    let why = migrate(root).unwrap_err();
    assert!(why[0].cause.contains(FASTIGNORE), "{why:?}");
    for (name, text) in files {
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), text);
    }
}

#[test]
fn old_exceptions_reopen_parents_and_keep_unrelated_siblings_excluded() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join(".fastgate")).unwrap();
    fs::write(root.join(OLD_FASTIGNORE), "/out/\n!/out/data/a\n").unwrap();
    let main = "[general]\nmin-version = '99.0.0'\n[cache]\nexclude = ['#hash', '!key', 'tail ', 'work'] # keep me\ninclude-ignored = ['out/data/{b,c}', 'top', 'work/**/*.json']\n";
    fs::write(root.join("fastgate.toml"), main).unwrap();
    migrate(root).unwrap();
    let general = fs::read_to_string(root.join("fastgate.toml")).unwrap();
    assert!(general.contains("99.0.0") && general.contains("# keep me"));
    let text = fs::read_to_string(root.join(FASTIGNORE)).unwrap();
    let rules = lines::parsed(&text).unwrap();
    for path in [
        "out/data/a",
        "out/data/b",
        "out/data/c",
        "top",
        "work/archive/row.json",
    ] {
        assert!(rules.keeps(Path::new(path), false), "{path}: {text}");
    }
    assert!(!rules.keeps(Path::new("nested/top"), false));
    for path in [
        "out/x",
        "out/data/d",
        "#hash",
        "deep/!key",
        "tail ",
        "work/archive/row.tmp",
    ] {
        assert!(rules.skips(Path::new(path), false), "{path}: {text}");
    }
}

#[test]
fn a_local_override_keeps_the_other_inherited_list() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join(boundary_file::FOLDER)).unwrap();
    fs::write(root.join("fastgate.toml"), "").unwrap();
    fs::write(root.join(boundary_file::path_of("a")), "paths = ['src/**']\nreads = ['uniform']\ninclude-ignored = ['extra']\n[target.t]\nrunner = 'pytest'\n").unwrap();
    fs::create_dir(root.join("extra")).unwrap();
    let local = root.join("fastgate.local.toml");
    fs::write(&local, "[target.t]\ninclude-ignored = []\n[target.own]\nboundary = 'a'\nreads = ['private']\nrunner = 'pytest'\n").unwrap();
    migrate(root).unwrap();
    let config: toml::Table = fs::read_to_string(local).unwrap().parse().unwrap();
    assert_eq!(
        config["target"]["t"]["reads"],
        toml::Value::from(vec!["uniform"])
    );
    assert_eq!(
        config["target"]["own"]["reads"],
        toml::Value::from(vec!["private", "extra/**"])
    );
}

#[test]
fn a_local_default_that_a_target_would_hide_stops_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join(boundary_file::FOLDER)).unwrap();
    let main = root.join("fastgate.toml");
    fs::write(&main, "").unwrap();
    let boundary = root.join(boundary_file::path_of("a"));
    let original = "paths = ['src/**']\n[target.t]\nrunner = 'pytest'\nreads = ['own']\n";
    fs::write(&boundary, original).unwrap();
    let local = root.join("fastgate.local.toml");
    let setting = "[boundary.a]\ninclude-ignored = ['local-data']\n";
    fs::write(&local, setting).unwrap();
    let why = migrate(root).unwrap_err();
    assert!(
        why[0].cause.contains("boundary.a.include-ignored"),
        "{why:?}"
    );
    for (file, expected) in [(main, ""), (boundary, original), (local, setting)] {
        assert_eq!(fs::read_to_string(file).unwrap(), expected);
    }
}
