use super::*;
use crate::config::load::boundary_file;
use crate::config::{LoadOptions, load, load_global};

/// The boundary of the project below as a file of its own.
const SUITE: &str = "\
paths = ['src/**']

[target.t]
runner = \"command\"
command = [\"true\"]
";

#[test]
fn migrates_project_includes_local_preserves_comments_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    let orig_main = "\
# Project header comment
[boundary.suite]
paths = ['src/**']

[project]
# Project ID comment
id = \"demo\" # inline id
include = [\"part.toml\"]
show-insights = false

# Defaults header
[defaults]
tier = \"heavy\" # inline tier
budget = \"15s\"
fail_fast = false

[rust]
build-once = false
one-target = \"group\"

[rust.test-profile]
# Debug comment
debug = 0
opt-level = 1
incremental = false

[target.t]
boundary = 'suite'
runner = \"command\"
command = [\"true\"]
";
    let orig_part = "[testing]\nthreads = 4\n";
    let orig_local = "[defaults]\nbudget = \"12s\"\n[rust.test-profile]\ndebug = \"project\"\n";
    let orig_extra = r#"{"defaults": {"budget": "9s"}}"#;

    fs::write(dir.path().join("fastgate.toml"), orig_main).unwrap();
    fs::write(dir.path().join("part.toml"), orig_part).unwrap();
    fs::write(dir.path().join("fastgate.local.toml"), orig_local).unwrap();
    fs::write(dir.path().join("fastgate.extra.json"), orig_extra).unwrap();

    // The loader reads a boundary only from a file of its own, so the values to keep come from a
    // project that has one, with every old key where it was.
    let (above, _) = orig_main.split_once("[target.t]").unwrap();
    let alone = above.replace("[boundary.suite]\npaths = ['src/**']\n", "");
    let suite = dir.path().join(boundary_file::path_of("suite"));
    fs::create_dir_all(suite.parent().unwrap()).unwrap();
    fs::write(&suite, SUITE).unwrap();
    fs::write(dir.path().join("fastgate.toml"), alone).unwrap();
    let before = load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap();
    fs::remove_dir_all(dir.path().join(".fastgate")).unwrap();
    fs::write(dir.path().join("fastgate.toml"), orig_main).unwrap();

    // Dry run changes nothing on disk and returns diffs.
    let dry = migrate_project(
        &Find::Upward(dir.path().into()),
        None,
        None,
        MigrateOptions {
            dry_run: true,
            check: false,
            version: None,
        },
    )
    .unwrap();
    assert_eq!(
        dry.files.len(),
        4,
        "three rewritten, and the boundary's own"
    );
    assert!(dry.files.iter().all(|f| !f.written && !f.diff.is_empty()));
    assert_eq!(
        fs::read_to_string(dir.path().join("fastgate.toml")).unwrap(),
        orig_main
    );
    assert_eq!(dry.extra_json_old_keys.len(), 1);
    assert_eq!(dry.extra_json_old_keys[0].old_key, "defaults.budget");

    // Real migration rewrites the three TOML files and leaves extra.json untouched.
    let applied = migrate_project(
        &Find::Upward(dir.path().into()),
        None,
        None,
        MigrateOptions::default(),
    )
    .unwrap();
    assert_eq!(applied.files.len(), 4);
    assert!(applied.files.iter().all(|f| f.written));
    assert_eq!(
        fs::read_to_string(dir.path().join("fastgate.extra.json")).unwrap(),
        orig_extra
    );

    let new_main = fs::read_to_string(dir.path().join("fastgate.toml")).unwrap();
    assert_migrated_main(&new_main);

    let after = load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap();
    assert_equivalent_project_config(&before, &after);

    // Second run changes nothing.
    let second = migrate_project(
        &Find::Upward(dir.path().into()),
        None,
        None,
        MigrateOptions::default(),
    )
    .unwrap();
    assert!(!second.has_changes());
}

fn assert_migrated_main(new_main: &str) {
    for comment in [
        "# Project ID comment",
        "# inline id",
        "# inline tier",
        "# Debug comment",
    ] {
        assert!(
            new_main.contains(comment),
            "lost comment `{comment}`:\n{new_main}"
        );
    }
    for old_hdr in ["[project]", "[defaults]", "[rust.test-profile]"] {
        assert!(!new_main.contains(old_hdr), "{new_main}");
    }
    for new_hdr in ["[general]", "[test]", "[rust.test]", "[rust.test.profile]"] {
        assert!(new_main.contains(new_hdr), "{new_main}");
    }
}

fn assert_equivalent_project_config(before: &crate::config::Loaded, after: &crate::config::Loaded) {
    // Only fastgate.extra.json still triggers FG2033; zero warnings from the migrated TOML files.
    let toml_warnings: Vec<_> = after
        .warnings
        .iter()
        .filter(|w| {
            w.code.id == "FG2033"
                && !w
                    .location
                    .as_ref()
                    .is_some_and(|l| l.file.to_string_lossy().ends_with("fastgate.extra.json"))
        })
        .collect();
    assert!(toml_warnings.is_empty(), "{toml_warnings:#?}");
    // The rewrite moves lines, so the place of a value in its file is the one thing that may differ.
    let placeless = |loaded: &crate::config::Loaded| {
        let mut config = loaded.config.clone();
        let model = std::sync::Arc::make_mut(&mut config.model);
        for target in model.targets.values_mut() {
            target.source.line = None;
        }
        let paths = model.rules.iter_mut().flat_map(|rule| &mut rule.paths);
        paths.for_each(|path| path.source.line = None);
        for group in model.groups.values_mut() {
            if let crate::select::GroupEdges::Reaches(users) = &mut group.edges {
                for user in users {
                    user.source.line = None;
                }
            }
        }
        config
    };
    assert_eq!(placeless(before), placeless(after));
}

#[test]
fn global_migration_moves_machine_tables_and_emits_coexistence_note() {
    let home = tempfile::tempdir().unwrap();
    let orig = "\
[defaults]
budget = \"45s\"
[builds]
# Keep RAM capped
ram-budget = \"4GiB\"
[cache]
max-pass-bytes = 1048576
max-trace-bytes = 262144
";
    fs::write(home.path().join("fastgate.toml"), orig).unwrap();
    let before = load_global(home.path()).unwrap();

    let report = migrate_global(home.path(), MigrateOptions::default()).unwrap();
    assert_eq!(report.files.len(), 1);
    assert!(report.files[0].written);
    assert_eq!(report.global_note, Some(GLOBAL_COEXISTENCE_NOTE));

    let text = fs::read_to_string(home.path().join("fastgate.toml")).unwrap();
    assert!(text.contains("# Keep RAM capped"), "{text}");
    assert!(text.contains("[ram]"), "{text}");
    assert!(text.contains("[retention]"), "{text}");
    assert!(!text.contains("[builds]"), "{text}");

    let after = load_global(home.path()).unwrap();
    assert!(after.warnings.is_empty(), "{:#?}", after.warnings);
    assert_eq!(
        before.global.ram.budget.as_ref().map(|b| &b.value),
        after.global.ram.budget.as_ref().map(|b| &b.value)
    );
    assert_eq!(
        before.global.retention.max_pass_bytes,
        after.global.retention.max_pass_bytes
    );
    assert_eq!(
        before.global.test.budget.value,
        after.global.test.budget.value
    );
}

#[test]
fn collision_stops_with_fg2034_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    let orig = "[defaults]\nbudget = \"10s\"\n[test]\nbudget = \"20s\"\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n";
    fs::write(dir.path().join("fastgate.toml"), orig).unwrap();
    let err = migrate_project(
        &Find::Upward(dir.path().into()),
        None,
        None,
        MigrateOptions::default(),
    )
    .expect_err("collision must stop");
    assert_eq!(err[0].code.id, "FG2034", "{err:?}");
    assert_eq!(
        fs::read_to_string(dir.path().join("fastgate.toml")).unwrap(),
        orig
    );
}

/// A config past the size cap is not read, so nothing is rewritten from part of it.
#[test]
fn a_config_past_the_size_cap_stops_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    let orig = format!("[testing]\nthreads = 4\n# {}\n", "x".repeat(8 << 20));
    fs::write(dir.path().join("fastgate.toml"), &orig).unwrap();
    let options = MigrateOptions::default();
    let which = Find::Upward(dir.path().into());
    let err = migrate_project(&which, None, None, options).expect_err("too long to read");
    assert!(err[0].cause.contains("larger than 8 MiB"), "{err:?}");
    let now = fs::read_to_string(dir.path().join("fastgate.toml")).unwrap();
    assert!(now == orig, "the file is left as it was");
}

#[test]
fn file_changed_on_disk_between_read_and_write_refuses_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastgate.toml");
    fs::write(
        &path,
        "[defaults]\nbudget = \"10s\"\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .unwrap();
    let concurrent =
        "[defaults]\nbudget = \"99s\"\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n";
    let err = run_migration(
        std::slice::from_ref(&path),
        dir.path(),
        false,
        MigrateOptions::default(),
        |_| {
            fs::write(&path, concurrent).unwrap();
        },
    )
    .expect_err("concurrent edit must stop");
    assert_eq!(err[0].code.id, "FG2002", "{err:?}");
    assert!(err[0].cause.contains("changed on disk"), "{err:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), concurrent);
}

/// The file after the rewrite, which must also pass all three pre-write checks.
pub(super) fn rewritten(text: &str) -> String {
    let shown = Path::new("fastgate.toml");
    let new = rewrite::rewrite_toml(text, false, "fastgate.toml").expect("rewrites");
    verify::verify_migration(text, &new, false, shown).expect("passes all three checks");
    new
}

#[test]
fn old_keys_in_inline_tables_and_dotted_keys_move_too() {
    for text in [
        "defaults = { budget = \"5s\", tier = \"heavy\" }\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
        "rust = { build-once = false, test-profile = { debug = 0 } }\n",
        "defaults.budget = \"5s\"\nproject.id = \"dotted\"\n",
        "general = { id = \"new\" }\n[defaults]\ntier = \"heavy\"\n",
        "[rust]\nbuild-once = false\ntest = { threads = 2 }\n",
    ] {
        let new = rewritten(text);
        assert_ne!(new, text);
        assert_eq!(rewritten(&new), new, "a second rewrite changes nothing");
    }
}

#[test]
fn a_file_with_no_old_key_is_left_byte_for_byte() {
    let text = "test = { budget = \"5s\" }   # kept\n\n\n[rust]\ntest = {threads=2}\n";
    assert_eq!(rewritten(text), text);
}

#[test]
fn a_value_where_a_table_belongs_is_an_error_and_not_a_crash() {
    let text = "test = 3\n[defaults]\nbudget = \"5s\"\n";
    let faults = rewrite::rewrite_toml(text, false, "fastgate.toml").expect_err("not a table");
    assert_eq!(faults[0].code.id, codes::config::WRONG_TYPE.id);
    assert!(faults[0].cause.contains("`test` in fastgate.toml"));
}

#[test]
fn partial_write_failure_names_files_already_written_and_one_a_power_cut_may_undo() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.toml");
    let second = dir.path().join("second.toml");
    let old = "[defaults]\nbudget = \"10s\"\n";
    fs::write(&first, old).unwrap();
    fs::write(&second, old).unwrap();
    let planned = vec![
        plan_one(&first, dir.path(), false).unwrap().unwrap(),
        plan_one(&second, dir.path(), false).unwrap().unwrap(),
    ];
    let mut count = 0;
    let faults = write_planned_with(planned, |path, bytes| {
        count += 1;
        if count == 1 {
            let _ = atomic_write(path, bytes)?;
            Ok(Written::DurabilityUnknown(std::io::Error::other(
                "no flush",
            )))
        } else {
            Err(vec![Diagnostic::error(
                &codes::config::UNREADABLE,
                format!("could not write {}: disk full", path.display()),
            )])
        }
    })
    .expect_err("second write fails");
    assert_eq!(faults[0].code.id, codes::config::UNREADABLE.id);
    assert!(
        faults[0]
            .notes
            .iter()
            .any(|n| n.contains("already written:") && n.contains(&first.display().to_string())),
        "expected already-written note naming {}, got {:?}",
        first.display(),
        faults[0].notes
    );
    let warned = &faults[1];
    assert_eq!(warned.severity, fastgate_diag::Severity::Warning);
    assert!(warned.cause.contains("first.toml") && warned.cause.contains("no flush"));
    assert!(fs::read_to_string(&first).unwrap().contains("[test]"));
    assert!(fs::read_to_string(&second).unwrap().contains("[defaults]"));
}

#[test]
fn moves_fastignore_and_materializes_inherited_reads_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join(".fastgate/boundaries")).unwrap();
    let main = root.join("fastgate.toml");
    let old = root.join(".fastgate/.fastignore");
    let boundary = root.join(".fastgate/boundaries/app.toml");
    fs::write(&old, "# reports\n/out/\n").unwrap();
    fs::write(
        &main,
        "[cache]\nexclude = ['logs']\ninclude-ignored = ['fixture']\n",
    )
    .unwrap();
    fs::write(&boundary, "paths = ['app/**']\nreads = ['shared']\ninclude-ignored = ['data']\n[target.a]\nrunner = 'command'\ncommand = ['true']\n[target.b]\nrunner = 'command'\ncommand = ['true']\nreads = []\ninclude-ignored = []\n").unwrap();
    let migrate = |dry_run| {
        migrate_project(
            &Find::File(main.clone()),
            None,
            None,
            MigrateOptions {
                dry_run,
                version: Some("0.4.0"),
                ..Default::default()
            },
        )
        .unwrap()
    };
    assert!(migrate(true).has_changes());
    assert!(old.exists() && !root.join(".fastignore").exists());
    migrate(false);
    assert!(!old.exists());
    let patterns = fs::read_to_string(root.join(".fastignore")).unwrap();
    assert_eq!(patterns, "# reports\n/out/\nlogs\n!/fixture\n");
    let read = |file| {
        fs::read_to_string(file)
            .unwrap()
            .parse::<toml::Table>()
            .unwrap()
    };
    let config = read(main.clone());
    assert_eq!(config["general"]["min-version"].as_str(), Some("0.4.0"));
    assert!(!config.to_string().contains("exclude"));
    let config = read(boundary);
    assert!(!config.to_string().contains("include-ignored"));
    let targets = &config["target"];
    let reads = targets["a"]
        .get("reads")
        .or_else(|| config.get("reads"))
        .unwrap();
    assert_eq!(
        reads.as_array().unwrap(),
        &["shared", "data"].map(toml::Value::from)
    );
    assert!(targets["b"]["reads"].as_array().unwrap().is_empty());
    assert!(!migrate(false).has_changes());
}

/// The old switch of the builds cleanup changes its value as well as its name. Whatever a load
/// warns of, a migration clears, and the file means what it meant.
#[test]
fn the_old_cleanup_switch_goes_and_the_load_warns_no_more() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join(OLD_MAIN);
    for (old, new) in [
        (
            "[retention]\n# mine\nclean-old-builds = false # why\nlisted-runs = 200\n",
            "[retention]\n# mine\nold-builds-after-days = 0 # why\nlisted-runs = 200\n",
        ),
        (
            "[retention]\r\n# mine\r\nclean-old-builds = true\r\nlisted-runs = 200\r\n",
            "[retention]\r\n# mine\r\nlisted-runs = 200\r\n",
        ),
        (
            "\u{feff}retention.clean-old-builds = true # why",
            "\u{feff}# why",
        ),
        (
            "[retention]\nclean-old-builds = false\nold-builds-after-days = 0\n",
            "[retention]\nold-builds-after-days = 0\n",
        ),
        (
            "retention = { clean-old-builds = true, listed-runs = 200 }\n",
            "retention = { listed-runs = 200 }\n",
        ),
        // A value of another kind keeps for the new key to judge.
        (
            "[retention]\nclean-old-builds = 5\n",
            "[retention]\nold-builds-after-days = 5\n",
        ),
        // Beside another old key.
        (
            "[retention]\nclean-old-builds = false\n[defaults]\nbudget = '15s'\n",
            "[retention]\nold-builds-after-days = 0\n[test]\nbudget = '15s'\n",
        ),
    ] {
        fs::write(&file, old).unwrap();
        let before = load_global(home.path()).expect(old);
        assert!(!before.warnings.is_empty(), "{old}");
        let report = migrate_global(home.path(), MigrateOptions::default()).expect(old);
        assert!(report.has_changes(), "{old}");
        assert_eq!(fs::read_to_string(&file).unwrap(), new);
        let after = load_global(home.path()).expect(new);
        assert!(after.warnings.is_empty(), "{new}: {:?}", after.warnings);
        assert_eq!(after.global, before.global, "{old}");
        let again = migrate_global(home.path(), MigrateOptions::default()).expect(new);
        assert!(!again.has_changes(), "{new}");
    }

    let both = "[retention]\nclean-old-builds = false\nold-builds-after-days = 3\n";
    fs::write(&file, both).unwrap();
    let faults = migrate_global(home.path(), MigrateOptions::default()).expect_err("two answers");
    assert_eq!(faults[0].code.id, "FG2034", "{faults:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), both);
}
