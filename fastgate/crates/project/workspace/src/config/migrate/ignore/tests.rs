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
    // The comment on the moved key goes with it, and so does the table it emptied.
    assert!(
        general.contains("99.0.0") && !general.contains("# keep me"),
        "{general}"
    );
    assert!(!general.contains("[cache]"), "{general}");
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

#[test]
fn a_cache_table_that_migrate_empties_goes_with_the_comments_of_its_keys() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let main = "[general]\nmin-version = '0.4.0'\n\n# what the cache skips\n[cache]\n# build output is noise\nexclude = ['logs']\n# one report is an input\ninclude-ignored = ['logs/report.json'] # kept by hand\n\n[test]\nfail-fast = false\n";
    fs::write(root.join("fastgate.toml"), main).unwrap();
    migrate(root).unwrap();
    let text = fs::read_to_string(root.join("fastgate.toml")).unwrap();
    for gone in [
        "[cache]",
        "what the cache skips",
        "noise",
        "one report",
        "kept by hand",
    ] {
        assert!(!text.contains(gone), "{gone}: {text}");
    }
    for kept in ["[general]", "[test]", "fail-fast = false"] {
        assert!(text.contains(kept), "{kept}: {text}");
    }
}

#[test]
fn a_cache_table_keeps_its_other_keys_and_their_comments() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let main = "[general]\nmin-version = '0.4.0'\n\n[cache]\n# keep the defaults off\ndefault-excludes = false\n# build output is noise\nexclude = ['logs']\n";
    fs::write(root.join("fastgate.toml"), main).unwrap();
    migrate(root).unwrap();
    let text = fs::read_to_string(root.join("fastgate.toml")).unwrap();
    for kept in [
        "[cache]",
        "# keep the defaults off",
        "default-excludes = false",
    ] {
        assert!(text.contains(kept), "{kept}: {text}");
    }
    assert!(!text.contains("noise"), "{text}");
}

/// Migrates `main` in a new project and returns the new `fastgate.toml`.
fn migrated(main: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("fastgate.toml"), main).unwrap();
    migrate(root).unwrap();
    fs::read_to_string(root.join("fastgate.toml")).unwrap()
}

/// toml_edit keeps every comment above an item in that item's prefix, so a removed key or table
/// takes only the comment block right above it, and a comment a blank line apart stays in place.
#[test]
fn a_comment_a_blank_line_above_a_moved_key_stays_where_it_was() {
    let cases = [
        // The file's header, when `[cache]` comes first.
        (
            "# the project's header\n\n[cache]\n# moved\nexclude = ['logs']\n\n[test]\nfail-fast = false\n",
            "# the project's header",
            "[test]",
        ),
        // A note under an earlier key that stays.
        (
            "[cache]\ndefault-excludes = false\n# about the defaults\n\n# moved\nexclude = ['logs']\n\n[test]\nfail-fast = false\n",
            "# about the defaults",
            "[test]",
        ),
        // A note under the key before a `[cache]` that goes.
        (
            "[general]\nmin-version = '0.4.0'\n# about the version\n\n[cache]\nexclude = ['logs'] # moved\n",
            "# about the version",
            "",
        ),
        // An intro to a `[cache]` that keeps another key.
        (
            "[cache]\n# what the cache does\n\n# moved\nexclude = ['logs']\ndefault-excludes = false\n",
            "# what the cache does",
            "default-excludes = false",
        ),
    ];
    let mut wrong = Vec::new();
    for (main, kept, before) in cases {
        let text = migrated(main);
        let at = text.find(kept);
        let ahead = before.is_empty() || at.is_some_and(|at| text[at..].contains(before));
        if at.is_none() || !ahead || text.contains("# moved") {
            wrong.push(format!(
                "`{kept}` before `{before}`, `# moved` gone:\n{text}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n---\n"));
}

/// Migrating one file never touches a `[cache]` table that file did not move a key out of.
#[test]
fn an_empty_cache_table_in_another_file_stays() {
    for (moved, empty) in [
        ("fastgate.toml", "part.toml"),
        ("part.toml", "fastgate.toml"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let include = "[general]\ninclude = ['part.toml']\n";
        let main = if moved == "fastgate.toml" {
            ""
        } else {
            include
        };
        let first = if moved == "fastgate.toml" {
            include
        } else {
            ""
        };
        fs::write(
            root.join(moved),
            format!("{first}[cache]\nexclude = ['logs']\n"),
        )
        .unwrap();
        fs::write(
            root.join(empty),
            format!("{main}# kept on purpose\n[cache]\n"),
        )
        .unwrap();
        migrate(root).unwrap();
        let text = fs::read_to_string(root.join(empty)).unwrap();
        assert!(
            text.contains("# kept on purpose\n[cache]\n"),
            "{empty}: {text}"
        );
    }
}
