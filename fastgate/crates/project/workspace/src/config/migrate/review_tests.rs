//! Permanent regression tests for comment, formatting, BOM, CRLF, verifier, and file-safety
//! guarantees of `fastgate config migrate`.

use super::tests::rewritten;
use super::*;

const TARGET_T: &str = "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n";

#[test]
fn review_comment_and_layout_cases_preserve_every_comment_and_untouched_line() {
    let out = rewritten(&format!(
        "# top\n[defaults] # why fast\nbudget = \"5s\" # five\n# last words\n\n{TARGET_T}"
    ));
    assert_eq!(
        out,
        format!("# top\n[test] # why fast\nbudget = \"5s\" # five\n# last words\n\n{TARGET_T}")
    );

    let out = rewritten(&format!(
        "# about defaults\n[defaults] # hdr\nbudget = \"5s\"\n\n[test]\nthreads = 2\n\n{TARGET_T}"
    ));
    assert!(
        out.contains("# about defaults\n# hdr\nbudget = \"5s\"\n"),
        "{out}"
    );
    assert!(out.contains("[test]\nthreads = 2\n"), "{out}");

    let out = rewritten(&format!(
        "# about defaults\n[defaults] # hdr\n# tier words\ntier = \"fast\"\n# budget words\nbudget = \"5s\"\n\n{TARGET_T}"
    ));
    for c in [
        "# about defaults",
        "# hdr",
        "# tier words",
        "# budget words",
    ] {
        assert_eq!(out.matches(c).count(), 1, "missing/dup `{c}` in:\n{out}");
    }

    let out = rewritten(&format!(
        "# keep me\n[defaults] # and me\n# and this\n\n{TARGET_T}"
    ));
    assert_eq!(
        out,
        format!("# keep me\n# and me\n# and this\n\n{TARGET_T}")
    );

    let out = rewritten(&format!(
        "# t\n[testing] # x\nbudget = \"5s\"\n# end\n{TARGET_T}"
    ));
    assert_eq!(
        out,
        format!("# t\n[test] # x\nbudget = \"5s\"\n# end\n{TARGET_T}")
    );

    let out = rewritten(&format!(
        "{TARGET_T}\n[defaults]\nbudget = \"5s\"\n# commented = out\n"
    ));
    assert!(out.ends_with("# commented = out\n"), "{out}");
    let out = rewritten(&format!("{TARGET_T}\n[defaults]\nbudget = \"5s\" # x"));
    assert_eq!(out, format!("{TARGET_T}\n[test]\nbudget = \"5s\" # x"));
}

#[test]
fn inline_dotted_array_and_quoted_cases_preserve_comments_and_order() {
    let out = rewritten(&format!(
        "# d\ndefaults = {{ budget = \"5s\", tier = \"fast\" }} # tail\nrust = {{ build-once = true, threads = 3 }} # rtail\n\n{TARGET_T}"
    ));
    for c in ["# d", "# tail", "# rtail"] {
        assert_eq!(out.matches(c).count(), 1, "missing/dup `{c}` in:\n{out}");
    }
    let out = rewritten(&format!(
        "defaults = {{ # c1\n  budget = \"5s\", # c2\n  tier = \"fast\",\n}}\n\n{TARGET_T}"
    ));
    for c in ["# c1", "# c2"] {
        assert_eq!(out.matches(c).count(), 1, "missing/dup `{c}` in:\n{out}");
    }

    let out = rewritten(&format!(
        "# dd\ndefaults.budget = \"5s\" # tail\n# tt\ndefaults.tier = \"fast\"\nrust.build-once = true # bo\n\n{TARGET_T}"
    ));
    assert_eq!(
        out,
        format!(
            "# dd\ntest.budget = \"5s\" # tail\n# tt\ngeneral.tier = \"fast\"\nrust.test.build-once = true # bo\n\n{TARGET_T}"
        )
    );
    let out = rewritten(&format!(
        "[rust]\n# op\ntest-profile.debug = 0 # z\nthreads = 2\n\n{TARGET_T}"
    ));
    assert_eq!(
        out,
        format!("[rust]\n# op\ntest.profile.debug = 0 # z\nthreads = 2\n\n{TARGET_T}")
    );

    let out = rewritten(&format!(
        "{TARGET_T}\n# r1\n[[rule]]\npaths = [\"a\"]\ntargets = [\"t\"]\n\n# dd\n[defaults]\nbudget = \"5s\"\n\n# r2\n[[rule]]\npaths = [\"b\"]\ntargets = [\"t\"]\n"
    ));
    assert!(out.contains("# dd\n[test]\nbudget = \"5s\"\n"), "{out}");

    let out = rewritten(&format!("[\"defaults\"]\n\"budget\" = '5s'\n\n{TARGET_T}"));
    assert_eq!(out, format!("[test]\n\"budget\" = '5s'\n\n{TARGET_T}"));

    let out = rewritten(&format!(
        "test.threads = 2\n[defaults]\nbudget = \"5s\"\n\n{TARGET_T}"
    ));
    assert!(
        out.contains("test.threads = 2\ntest.budget = \"5s\"\n"),
        "{out}"
    );
}

#[test]
fn crlf_mixed_crlf_multiline_string_and_bom_are_preserved() {
    let crlf_in = format!(
        "# a\r\n[defaults]\r\nbudget = \"5s\" # b\r\n\r\n{}",
        TARGET_T.replace('\n', "\r\n")
    );
    let crlf_out = rewritten(&crlf_in);
    assert_eq!(
        crlf_out.matches("\r\n").count(),
        crlf_in.matches("\r\n").count()
    );
    assert!(crlf_out.contains("[test]\r\n"), "{crlf_out:?}");

    let multi = "[defaults]\r\nbudget = \"5s\"\r\n[target.t]\r\nrunner = \"command\"\r\ncommand = [\"true\"]\r\ndescription = \"\"\"a\r\nb\"\"\"\r\n";
    let multi_out = rewritten(multi);
    assert!(
        multi_out.contains("description = \"\"\"a\r\nb\"\"\"\r\n"),
        "{multi_out:?}"
    );

    let mixed = format!("[defaults]\nbudget = \"5s\"\n# dos line\r\n{TARGET_T}");
    let mixed_out = rewritten(&mixed);
    assert!(mixed_out.contains("# dos line\r\n"), "{mixed_out:?}");

    let bom_in = format!("\u{feff}[defaults]\nbudget = \"5s\"\n{TARGET_T}");
    let bom_out = rewritten(&bom_in);
    assert!(bom_out.starts_with('\u{feff}'), "{bom_out:?}");
    assert_eq!(
        bom_out,
        format!("\u{feff}[test]\nbudget = \"5s\"\n{TARGET_T}")
    );
}

#[test]
fn global_migration_preserves_header_and_inline_comments() {
    let old = "# c\n[builds] # cc\nram-budget = \"1GiB\"\n[cache]\nmax-pass-bytes = 4 # k\npass-env = [\"A\"]\n";
    let new = rewrite::rewrite_toml(old, true, "fastgate.toml").expect("rewrites");
    verify::verify_migration(old, &new, true, Path::new("fastgate.toml")).expect("verifies");
    assert_eq!(
        new,
        "# c\n[ram] # cc\nbudget = \"1GiB\"\n[cache]\npass-env = [\"A\"]\n\n[retention]\nmax-pass-bytes = 4 # k\n"
    );
}

#[test]
fn pre_write_verifier_catches_all_three_checks_and_lists_manual_moves() {
    let old = "\u{feff}# keep\r\n[defaults]\r\nbudget = \"5s\"\r\n[target.t]\r\nrunner = \"command\"\r\ncommand = [\"true\"]\r\n";
    let shown = Path::new("fastgate.toml");

    let bad_value = old.replace("[defaults]", "[test]").replace("5s", "9s");
    let err = verify::verify_migration(old, &bad_value, false, shown).expect_err("must fail");
    assert!(
        err[0]
            .notes
            .iter()
            .any(|n| n.contains("defaults.budget -> test.budget")),
        "{err:?}"
    );

    let dropped_comment = old
        .replace("# keep\r\n", "")
        .replace("[defaults]", "[test]");
    let err = verify::verify_migration(old, &dropped_comment, false, shown).expect_err("must fail");
    assert!(err[0].cause.contains("comments"), "{err:?}");
    assert!(
        err[0]
            .notes
            .iter()
            .any(|n| n.contains("defaults.budget -> test.budget")),
        "{err:?}"
    );
    let dropped_bom = old
        .trim_start_matches('\u{feff}')
        .replace("[defaults]", "[test]");
    let err = verify::verify_migration(old, &dropped_bom, false, shown).expect_err("must fail");
    assert!(err[0].cause.contains("BOM"), "{err:?}");

    let bad_eol = old
        .replace("[defaults]", "[test]")
        .replace("[target.t]\r\n", "[target.t]\n");
    let err = verify::verify_migration(old, &bad_eol, false, shown).expect_err("must fail");
    assert!(err[0].cause.contains("untouched line"), "{err:?}");
    assert!(
        err[0]
            .notes
            .iter()
            .any(|n| n.contains("defaults.budget -> test.budget")),
        "{err:?}"
    );
}

#[test]
fn read_only_and_hard_linked_files_refuse_and_write_nothing() {
    let ro_dir = tempfile::tempdir().unwrap();
    fs::create_dir(ro_dir.path().join(".git")).unwrap();
    let ro_cfg = ro_dir.path().join("fastgate.toml");
    let orig = "[defaults]\nbudget = \"5s\"\n".to_owned();
    fs::write(&ro_cfg, &orig).unwrap();
    let mut perms = fs::metadata(&ro_cfg).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&ro_cfg, perms).unwrap();
    let err = migrate_project(
        &Find::Upward(ro_dir.path().into()),
        None,
        None,
        MigrateOptions::default(),
    )
    .expect_err("read-only must fail");
    assert!(err[0].cause.contains("read-only"), "{err:?}");
    assert_eq!(fs::read_to_string(&ro_cfg).unwrap(), orig);

    let hl_dir = tempfile::tempdir().unwrap();
    fs::create_dir(hl_dir.path().join(".git")).unwrap();
    let hl_cfg = hl_dir.path().join("fastgate.toml");
    fs::write(&hl_cfg, &orig).unwrap();
    let other = hl_dir.path().join("other.toml");
    fs::hard_link(&hl_cfg, &other).unwrap();
    let err = migrate_project(
        &Find::Upward(hl_dir.path().into()),
        None,
        None,
        MigrateOptions::default(),
    )
    .expect_err("hard link must fail");
    assert!(err[0].cause.contains("hard links"), "{err:?}");
    assert_eq!(fs::read_to_string(&hl_cfg).unwrap(), orig);
    assert_eq!(fs::read_to_string(&other).unwrap(), orig);
}

#[cfg(unix)]
#[test]
fn symlinked_project_and_include_files_edit_target_and_name_target_path() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();

    let real_main = dir.path().join("real.toml");
    let real_inc = dir.path().join("real-inc.toml");
    fs::write(
        &real_main,
        "[project]\ninclude = [\"sub/*.toml\"]\n[defaults]\nbudget = \"5s\"\n",
    )
    .unwrap();
    fs::write(&real_inc, "[rust]\nbuild-once = true\n").unwrap();
    std::os::unix::fs::symlink("real.toml", dir.path().join("fastgate.toml")).unwrap();
    std::os::unix::fs::symlink("../real-inc.toml", dir.path().join("sub/a.toml")).unwrap();

    let report = migrate_project(
        &Find::Upward(dir.path().into()),
        None,
        None,
        MigrateOptions::default(),
    )
    .expect("symlinks migrate their targets");
    assert_eq!(report.files.len(), 2);
    assert!(
        fs::symlink_metadata(dir.path().join("fastgate.toml"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::symlink_metadata(dir.path().join("sub/a.toml"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let paths: Vec<_> = report.files.iter().map(|f| f.path.clone()).collect();
    assert!(paths.iter().any(|p| p.ends_with("real.toml")), "{paths:?}");
    assert!(
        paths.iter().any(|p| p.ends_with("real-inc.toml")),
        "{paths:?}"
    );
    assert!(report.files[0].diff.contains("--- real.toml"));
    assert!(fs::read_to_string(&real_main).unwrap().contains("[test]"));
    assert!(
        fs::read_to_string(&real_inc)
            .unwrap()
            .contains("[rust.test]")
    );
}

#[test]
fn moved_old_table_moves_tail_and_blank_separated_comments_and_never_leaks_into_neighbor() {
    // Tail comment after moved table stays in [test], not [target.web].
    let out = rewritten(
        "[test]\nthreads = 2\n\n[target.web]\nrunner = \"command\"\ncommand = [\"true\"]\n\n[defaults]\nbudget = \"5s\"\n# budget = \"60s\"   # slow laptops: use this one\n",
    );
    assert!(
        out.contains("[test]\nthreads = 2\nbudget = \"5s\"\n# budget = \"60s\"   # slow laptops: use this one\n"),
        "{out}"
    );
    assert!(
        out.trim_end().ends_with("command = [\"true\"]"),
        "comment leaked under [target.web]:\n{out}"
    );

    // Comment separated from key by a blank line moves with the key into [test].
    let out = rewritten(&format!(
        "[test]\nthreads = 2\n\n{TARGET_T}\n[defaults]\n# Budget: agreed with the team.\n\nbudget = \"5s\"\n\n# Fail fast: no.\n\nfail_fast = false\n"
    ));
    assert!(
        out.contains("# Budget: agreed with the team.\nbudget = \"5s\"\n# Fail fast: no.\nfail-fast = false\n"),
        "{out}"
    );
    assert!(
        out.trim_end().ends_with("command = [\"true\"]"),
        "comment leaked under [target.t]:\n{out}"
    );

    // Tail comment in [defaults] moves to [test], while header comment directly above [target.t] stays with [target.t].
    let out = rewritten(
        "[test]\nthreads = 2\n\n[target.a]\nrunner = \"command\"\ncommand = [\"true\"]\n\n[defaults]\n# five is enough\nbudget = \"5s\"\n# tier = \"fast\"   # turn on for CI\n\n# targets\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    );
    assert!(
        out.contains("# five is enough\nbudget = \"5s\"\n# tier = \"fast\"   # turn on for CI\n"),
        "{out}"
    );
    assert!(out.contains("# targets\n[target.t]\n"), "{out}");

    // Empty [defaults] with a comment after [target.t] becomes [test], not a comment inside [target.t].
    let out = rewritten(&format!("{TARGET_T}\n[defaults]\n# budget = \"60s\"\n"));
    assert_eq!(out, format!("{TARGET_T}\n[test]\n# budget = \"60s\"\n"));

    // Empty [defaults] with a comment when [test] already exists moves its comment into [test].
    let out = rewritten(&format!(
        "[test]\nthreads = 2\n\n{TARGET_T}\n[defaults]\n# budget = \"60s\"\n"
    ));
    assert!(
        out.contains("[test]\nthreads = 2\n# budget = \"60s\"\n"),
        "{out}"
    );
    assert!(out.trim_end().ends_with("command = [\"true\"]"), "{out}");
}

#[test]
fn multiline_string_whose_last_line_starts_with_hash_migrates_cleanly() {
    let out = rewritten(
        "[test]\nthreads = 2\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\ndescription = \"\"\"\n[defaults]\nbudget = \"9s\"\n# x\"\"\"\n[defaults]\nbudget = \"5s\"\n",
    );
    assert!(
        out.contains("description = \"\"\"\n[defaults]\nbudget = \"9s\"\n# x\"\"\"\n"),
        "{out}"
    );
    assert!(
        out.contains("[test]\nthreads = 2\nbudget = \"5s\"\n"),
        "{out}"
    );
}

#[test]
fn verifier_catches_comment_leaking_into_unrelated_table() {
    let old = "[test]\nthreads = 2\n\n[target.web]\nrunner = \"command\"\ncommand = [\"true\"]\n\n[defaults]\nbudget = \"5s\"\n# budget = \"60s\"\n";
    let leaked = "[test]\nthreads = 2\nbudget = \"5s\"\n\n[target.web]\nrunner = \"command\"\ncommand = [\"true\"]\n\n# budget = \"60s\"\n";
    let err = verify::verify_migration(old, leaked, false, Path::new("fastgate.toml"))
        .expect_err("leaked comment must be refused");
    assert!(
        err[0].cause.contains("unrelated table") || err[0].cause.contains("changed the table"),
        "{err:?}"
    );
}

#[test]
fn empty_old_table_with_leading_comment_and_existing_general_migrates_cleanly() {
    for input in [
        format!("{TARGET_T}\n# defaults live here\n[defaults]\n"),
        format!("# settings\n[project]\n\n{TARGET_T}"),
        format!("{TARGET_T}\n# machine defaults\n[defaults]\n\n[go]\nthreads = 2\n"),
        format!("{TARGET_T}\n# project\n[project]\n\n[rust]\nthreads = 2\n"),
        format!(
            "[general]\nmin-version = \"0.1.0\"\n\n{TARGET_T}\n# d-note\n[defaults]\n# body-note\n\n[go]\nthreads = 2\n"
        ),
    ] {
        let out = rewritten(&input);
        assert!(
            !out.contains("[defaults]") && !out.contains("[project]"),
            "{out}"
        );
    }
}

#[test]
fn the_projects_folder_migrates_and_fastgates_own_home_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let old = "[defaults]\nbudget = \"12s\"\n";
    for folder in [".git", ".fastgate/targets", ".fastgate/local"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    fs::write(root.join("fastgate.toml"), "").unwrap();
    fs::write(root.join(".fastgate/targets/a.toml"), old).unwrap();
    fs::write(root.join(".fastgate/local/me.toml"), old).unwrap();
    let which = Find::Upward(root.into());
    let migrate = |home: Option<&Path>| {
        let options = MigrateOptions::default();
        migrate_project(&which, home, None, options).unwrap().files
    };
    assert!(migrate(Some(&root.join(".fastgate"))).is_empty());
    let written = migrate(None);
    assert_eq!(written.len(), 3, "{written:#?}");
    assert!(!root.join(".fastgate/targets").exists());
    for file in ["fastgate.toml", ".fastgate/local/me.toml"] {
        let text = fs::read_to_string(root.join(file)).unwrap();
        assert!(text.contains("[test]"), "{file}: {text}");
    }
}
