use super::{LIB, NATIVE, OTHER_TYPES, UNIT, app, code, fs, git, project, report, set_app, unit};
use crate::common::{commit, write_script};
use std::path::Path;

#[test]
fn a_rust_edit_selecting_every_lint_unit_skips_cargo_graph_discovery() {
    let sample = project();
    let helper = sample.home.path().join("probe-bin");
    let called = sample.home.path().join("graph-was-read");
    fs::create_dir(&helper).unwrap();
    write_script(
        &helper.join("cargo"),
        "#!/bin/sh\nprintf 'called\\n' > \"$FG_GRAPH_MARKER\"\nexit 1\n",
    );
    sample.write("src/lib.rs", &format!("{LIB}// one edit\n"));
    let path = format!("{}:{}", helper.display(), std::env::var("PATH").unwrap());
    let (doc, out) = sample.json_env(
        &["run", "--only", "lint", "--delta", "HEAD"],
        &[
            crate::common::LIGHT_JOBS,
            ("PATH", &path),
            ("FG_GRAPH_MARKER", called.to_str().unwrap()),
        ],
    );
    assert_eq!(code(&out), 0, "{doc:#}");
    let units = doc["targets"].as_array().unwrap();
    assert_eq!(units.len(), 2);
    assert_eq!(unit(&doc["targets"], "app.format")["checked"], 1);
    assert!(!called.exists());
}

#[test]
fn named_clippy_units_are_no_work_on_a_clean_tree() {
    let sample = project();
    set_app(&sample, &app(&[OTHER_TYPES, UNIT]));
    commit(sample.dir.path(), "a type check of its own");
    for name in ["app.lint", "app.typecheck"] {
        let doc = report(&sample, &["run", name, "--delta", "HEAD"], 0);
        assert_eq!(doc["verdict"]["state"], "no_work", "{doc:#}");
        assert_eq!(doc["targets"].as_array().unwrap().len(), 0, "{doc:#}");
    }
}

#[test]
fn failed_build_scripts_report_cargo_stderr_as_findings() {
    let sample = project();
    sample.write("src/lib.rs", &format!("{LIB}// failed-build-script\n"));
    let doc = report(&sample, &["run", "app.lint"], 1);
    assert_eq!(doc["targets"][0]["status"], "failed");
    let findings = doc["targets"][0]["findings"].as_array().unwrap();
    assert!(
        findings
            .iter()
            .any(|f| f["message"] == "failed to run custom build command")
    );
    assert!(
        findings
            .iter()
            .any(|f| f["message"] == "fixture@0.0.0: native build warning")
    );
}

#[test]
fn refuses_a_clippy_config_created_during_the_check() {
    let sample = project();
    let shared = sample.home.path().join("clippy");
    fs::create_dir(&shared).unwrap();
    sample.write("src/lib.rs", &format!("{LIB}// create-clippy-config\n"));
    let (doc, out) = sample.json_env(
        &["run", "app.lint"],
        &[
            crate::common::LIGHT_JOBS,
            ("CLIPPY_CONF_DIR", shared.to_str().unwrap()),
        ],
    );
    assert_eq!(code(&out), 3, "{doc:#}");
    assert!(shared.join("clippy.toml").is_file());
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "FG9013"),
        "{doc:#}"
    );
}

#[test]
fn rustfmt_reads_target_edition_and_defers_to_its_config() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("src/lib.rs"), format!("{LIB}// edit\n")).unwrap();
    for edition in ["2021", ""] {
        if edition.is_empty() {
            fs::write(root.join("rustfmt.toml"), "edition = '2018'\n").unwrap();
        }
        let (doc, out) = sample.json_env(
            &["run", "app.format", "--delta", "HEAD"],
            &[
                crate::common::LIGHT_JOBS,
                ("FG_FIXTURE_CARGO_TARGET_EDITION", "2021"),
                ("FG_FIXTURE_RUSTFMT_EDITION", edition),
            ],
        );
        assert_eq!(code(&out), 0, "{doc:#}");
    }
}

/// `cargo fmt` finds a module only through a plain `mod` line, so each file and folder of the
/// commands needs one, or its code is never formatted.
#[test]
fn every_command_module_is_declared_where_cargo_fmt_finds_it() {
    let commands = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands");
    let text = fs::read_to_string(commands.join("mod.rs")).unwrap();
    let declared: Vec<&str> = text
        .lines()
        .map(|line| line.strip_prefix("pub(crate) ").unwrap_or(line))
        .collect();
    for entry in fs::read_dir(&commands).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap();
        assert!(
            name == "mod" || declared.contains(&format!("mod {name};").as_str()),
            "`src/commands/mod.rs` has no plain `mod {name};` line"
        );
    }
}

/// The cause FG9004 gives for `doc`'s first diagnostic.
fn cause(doc: &serde_json::Value) -> String {
    let said = &doc["diagnostics"][0];
    assert_eq!(said["code"], "FG9004", "{doc:#}");
    said["cause"].as_str().unwrap().to_owned()
}

#[test]
fn a_workspace_cargo_cannot_read_names_its_manifest_and_cargos_last_error() {
    let sample = project();
    sample.write("src/lib.rs", &format!("{LIB}// unreadable-workspace\n"));
    for args in [["run", "app.lint"], ["run", "app.format"]] {
        let doc = report(&sample, &args, 3);
        let cause = cause(&doc);
        assert!(cause.contains("Cargo.toml"), "{cause}");
        assert!(
            cause.ends_with("error: failed to load manifest for workspace member `vendor/odd`"),
            "{cause}"
        );
    }
}

#[test]
fn cargos_last_error_shows_without_secrets_or_escape_codes() {
    let sample = project();
    sample.write("src/lib.rs", &format!("{LIB}// leaky-workspace\n"));
    let token = "fixture-token-in-stderr";
    let doc = super::report_with_env(
        &sample,
        &["run", "app.lint"],
        3,
        &[("FIXTURE_API_TOKEN", token)],
    );
    let cause = cause(&doc);
    assert!(
        cause.ends_with(
            "Cargo.toml: error: could not fetch https://fixture:[redacted]@example.invalid/x \
             with [redacted]"
        ),
        "{cause}"
    );
    for leak in [token, "url-pass-in-stderr", "\u{1b}", "[0m"] {
        assert!(!cause.contains(leak), "{leak} in {cause}");
    }
}

#[test]
fn a_source_whose_manifest_cargo_does_not_report_is_named_with_it() {
    let sample = project();
    // Without this, the folder is a project that the boundary checks too.
    set_app(&sample, &format!("{NATIVE}root: .\n"));
    crate::common::commit(sample.dir.path(), "one project");
    sample.write("src/shared/Cargo.toml", "[workspace]\n");
    sample.write("src/shared/extra.rs", "pub fn extra() {}\n");
    let doc = report(&sample, &["run", "app.format"], 3);
    let cause = cause(&doc);
    assert!(cause.contains("src/shared/extra.rs"), "{cause}");
    assert!(cause.contains("src/shared/Cargo.toml"), "{cause}");
}

/// A folder that came beside Clippy stops it for what a build looks for by itself: its source and its
/// configs. The pass counts every ignored file, so after any other one the next run starts it again.
#[test]
fn a_folder_that_came_beside_clippy_leaves_no_pass_over_it() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join(".git/info/exclude"), "logs/\n").unwrap();
    fs::write(root.join("src/words.txt"), "one\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "a text that the unit watches"]);
    for (made, read, exit) in [
        ("logs/made.rs", "src/words.txt", 3),
        ("logs/clippy.toml", "src/words.txt", 3),
        ("logs/run.txt", "src/words.txt", 0),
        ("logs/run.txt", "logs/run.txt", 0),
    ] {
        let _ = fs::remove_dir_all(root.join("logs"));
        let text = format!("{LIB}// makes-during-check: {made}\n// fixture-deps: {read}\n");
        fs::write(root.join("src/lib.rs"), text).unwrap();
        let doc = report(&sample, &["run", "--only", "lint", "--delta", "HEAD"], exit);
        assert!(root.join(made).exists(), "{doc:#}");
        if exit == 0 {
            let next = report(&sample, &["run", "--only", "lint", "--delta", "HEAD"], 0);
            let clippy = unit(&next["targets"], "app.lint");
            assert_eq!(clippy["cache"]["state"], "fresh", "{read}: {next:#}");
        }
    }
}
