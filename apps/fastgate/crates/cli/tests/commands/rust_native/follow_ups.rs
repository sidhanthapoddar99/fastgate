use super::{LIB, code, fs, project, report};
use std::path::Path;
use std::process::Command;

#[test]
fn a_rust_edit_selecting_every_lint_unit_skips_cargo_graph_discovery() {
    let sample = project();
    let helper = sample.home.path().join("probe-bin");
    let called = sample.home.path().join("graph-was-read");
    fs::create_dir(&helper).unwrap();
    super::executable(
        &helper.join("cargo"),
        "#!/bin/sh\nprintf 'called\\n' > \"$FG_GRAPH_MARKER\"\nexit 1\n",
    );
    fs::write(
        sample.dir.path().join("src/lib.rs"),
        format!("{LIB}// one edit\n"),
    )
    .unwrap();
    let path = format!("{}:{}", helper.display(), std::env::var("PATH").unwrap());
    let (doc, out) = sample.json_env(
        &["lint", "--no-cache"],
        &[
            crate::common::LIGHT_JOBS,
            ("PATH", &path),
            ("FG_GRAPH_MARKER", called.to_str().unwrap()),
        ],
    );
    assert_eq!(code(&out), 0, "{doc:#}");
    let units = doc["units"].as_array().unwrap();
    assert_eq!(units.len(), 2);
    assert_eq!(units[1]["checked"], 1);
    assert!(!called.exists());
}

#[test]
fn named_clippy_units_are_no_work_on_a_clean_tree() {
    let sample = project();
    for args in [["lint", "clippy"], ["typecheck", "rust-types"]] {
        let doc = report(&sample, &args, 0);
        assert_eq!(doc["outcome"], "no-work", "{doc:#}");
        assert_eq!(doc["units"].as_array().unwrap().len(), 0, "{doc:#}");
    }
}

#[test]
fn failed_build_scripts_report_cargo_stderr_as_findings() {
    let sample = project();
    fs::write(
        sample.dir.path().join("src/lib.rs"),
        format!("{LIB}// failed-build-script\n"),
    )
    .unwrap();
    let doc = report(&sample, &["lint", "clippy"], 1);
    assert_eq!(doc["units"][0]["status"], "failed");
    let findings = doc["units"][0]["findings"].as_array().unwrap();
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
    fs::write(
        sample.dir.path().join("src/lib.rs"),
        format!("{LIB}// create-clippy-config\n"),
    )
    .unwrap();
    let (doc, out) = sample.json_env(
        &["lint", "clippy", "--no-cache"],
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
            &["lint", "format", "--no-cache"],
            &[
                crate::common::LIGHT_JOBS,
                ("FG_FIXTURE_CARGO_TARGET_EDITION", "2021"),
                ("FG_FIXTURE_RUSTFMT_EDITION", edition),
            ],
        );
        assert_eq!(code(&out), 0, "{doc:#}");
    }
}

#[test]
fn cargo_fmt_checks_command_modules_from_the_crate_root() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let commands = root.join("src/commands");
    fs::create_dir_all(&commands).unwrap();
    fs::write(root.join("src/main.rs"), "mod commands;\n\nfn main() {}\n").unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'format-commands'\nversion = '0.0.0'\nedition = '2024'\n[workspace]\n",
    )
    .unwrap();
    fs::write(
        commands.join("mod.rs"),
        include_str!("../../../src/commands/mod.rs"),
    )
    .unwrap();
    stub_command_modules(&commands);

    fs::write(commands.join("run.rs"), "pub const SENTINEL:u8=0;\n").unwrap();
    let cargo_fmt = || {
        let cargo = Path::new(env!("CARGO"));
        Command::new(cargo)
            .current_dir(root)
            .env("RUSTFMT", cargo.with_file_name("rustfmt"))
            .args(["fmt", "--check"])
            .output()
            .unwrap()
    };
    let red = cargo_fmt();
    assert!(
        !red.status.success()
            && String::from_utf8_lossy(&red.stdout).contains("src/commands/run.rs:"),
        "{red:?}"
    );

    fs::write(commands.join("run.rs"), "pub const SENTINEL: u8 = 0;\n").unwrap();
    let green = cargo_fmt();
    assert!(green.status.success(), "{green:?}");
}

fn stub_command_modules(target: &Path) {
    let commands = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands");
    for entry in fs::read_dir(commands).unwrap() {
        let path = entry.unwrap().path();
        let filename = path.file_name().unwrap();
        if filename == "mod.rs" {
            continue;
        }
        if path.extension().is_some_and(|ext| ext == "rs") || path.join("mod.rs").is_file() {
            fs::write(
                target.join(filename).with_extension("rs"),
                "pub const STUB: u8 = 0;\n",
            )
            .unwrap();
        }
    }
}
