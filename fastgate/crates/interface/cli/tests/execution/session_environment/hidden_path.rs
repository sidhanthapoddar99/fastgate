//! fastgate leaves every `PATH` folder whose path holds a name it never opens, such as a virtual
//! environment at `<project>/.env`, out of the tests' `PATH`. The run says so once, and refuses a
//! target whose program would then be another copy than the shell's.

use super::fixture;
use crate::common::{LIGHT_JOBS, code};
use std::path::Path;

const CONFIG: &str = r#"[boundary.lane]
paths = ["input.txt"]
[target.tool]
runner = "command"
boundary = 'lane'
command = ["tool"]
[target.plain]
runner = "command"
boundary = 'lane'
command = ["/bin/sh", "-c", "true"]
[target.plain-too]
runner = "command"
boundary = 'lane'
command = ["/bin/sh", "-c", "true"]
"#;

/// A program called `tool` in `folder` that leaves `ran` behind it.
fn tool(folder: &Path, ran: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(folder).unwrap();
    let program = folder.join("tool");
    std::fs::write(
        &program,
        format!("#!/bin/sh\necho ran > '{}'\n", ran.display()),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn warnings(doc: &serde_json::Value) -> Vec<String> {
    let all = doc["diagnostics"].as_array().cloned().unwrap_or_default();
    all.iter()
        .filter(|d| d["code"] == "FG6024")
        .map(|d| d.to_string())
        .collect()
}

#[test]
fn a_path_folder_fastgate_never_opens_is_said_once_and_refused_when_it_holds_the_program() {
    let sample = fixture(CONFIG);
    let root = sample.dir.path();
    std::fs::write(root.join(".gitignore"), "/.env/\n").unwrap();
    let outside = tempfile::tempdir().unwrap();
    let (venv_ran, system_ran) = (
        outside.path().join("venv-ran"),
        outside.path().join("system-ran"),
    );
    tool(&root.join(".env/bin"), &venv_ran);
    tool(&outside.path().join("bin"), &system_ran);
    let host = std::env::var("PATH").unwrap();
    let hidden = root.join(".env/bin");
    let search = format!(
        "{}:{}:{host}",
        hidden.display(),
        outside.path().join("bin").display()
    );

    let (doc, out) = sample.json_env(
        &["run", "plain", "plain-too"],
        &[LIGHT_JOBS, ("PATH", &search)],
    );
    assert_eq!(code(&out), 0, "{doc}");
    let said = warnings(&doc);
    assert_eq!(said.len(), 1, "{said:?}");
    for part in [
        format!("`{}`", hidden.display()),
        "`.env`".to_owned(),
        "`.venv`".to_owned(),
    ] {
        assert!(said[0].contains(&part), "{part}: {}", said[0]);
    }

    let (doc, out) = sample.json_env(&["run", "tool"], &[LIGHT_JOBS, ("PATH", &search)]);
    assert_eq!(code(&out), 3, "{doc}");
    let errors = doc["diagnostics"].to_string();
    for part in [
        format!("`{}`", hidden.display()),
        "holds `tool`".to_owned(),
        "`.venv`".to_owned(),
    ] {
        assert!(errors.contains(&part), "{part}: {errors}");
    }
    assert!(
        !system_ran.exists(),
        "the system's copy ran in the venv's place"
    );
    assert!(
        !venv_ran.exists(),
        "fastgate started a program it never opens"
    );

    // Without such a folder the run says nothing and runs the shell's copy.
    let search = format!("{}:{host}", outside.path().join("bin").display());
    let (doc, out) = sample.json_env(&["run", "tool", "plain"], &[LIGHT_JOBS, ("PATH", &search)]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(warnings(&doc), Vec::<String>::new());
    assert!(system_ran.exists());
}
