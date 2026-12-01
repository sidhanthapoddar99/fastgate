//! `fast-gate home status` on a missing, a relative and a newer home.

use crate::common::{Sample, code, stderr};

#[test]
fn a_missing_home_is_reported_and_not_created() {
    let s = Sample::without_home();
    let (doc, out) = s.json(&["home", "status"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["home"]["exists"], false);
    assert_eq!(doc["home"]["source"], "variable");
    assert!(
        !s.home.path().join("fastgate").exists(),
        "status must not create the home"
    );
}

#[test]
fn an_empty_fastgate_home_exits_2() {
    let out = Sample::new().run_env(&["home", "status"], &[("FASTGATE_HOME", "")]);
    assert_eq!(code(&out), 2);
    assert!(
        stderr(&out).starts_with("error[FG5001]: "),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_relative_or_tilde_fastgate_home_exits_2() {
    let s = Sample::new();
    for value in ["rel/fg", "~/fg"] {
        let out = s.run_env(&["home", "status"], &[("FASTGATE_HOME", value)]);
        assert_eq!(code(&out), 2, "{value}");
        assert!(
            stderr(&out).starts_with("error[FG5009]: "),
            "{}",
            stderr(&out)
        );
    }
}

#[test]
fn unset_fastgate_home_uses_home_and_creates_nothing() {
    let s = Sample::new();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_fast-gate"))
        .args(["home", "status", "--json"])
        .current_dir(s.dir.path())
        .env_clear()
        .env("HOME", s.home.path())
        .output()
        .expect("runs");
    assert_eq!(code(&out), 0);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    assert_eq!(doc["home"]["source"], "default");
    assert!(!s.home.path().join(".fastgate").exists());
}

#[test]
fn a_newer_home_is_a_warning_in_status() {
    let s = Sample::new();
    let root = s.home.path().join("fastgate");
    std::fs::create_dir_all(&root).expect("mkdir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    }
    std::fs::write(root.join("VERSION"), "99 99\n").expect("write");
    let (doc, out) = s.json(&["home", "status"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["home"]["version"]["written"], 99);
    assert_eq!(doc["diagnostics"][0]["code"], "FG5003");
    assert_eq!(doc["diagnostics"][0]["severity"], "warning");
}

#[cfg(unix)]
#[test]
fn a_home_path_json_cannot_hold_is_fg1012_and_errors_render_lossily() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let s = Sample::new();
    let root = s.home.path().join(OsStr::from_bytes(b"fg-\xff"));
    std::fs::create_dir_all(&root).expect("mkdir");
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_fast-gate"))
            .args(args)
            .current_dir(s.dir.path())
            .env_clear()
            .env("HOME", s.home.path())
            .env("FASTGATE_HOME", &root)
            .output()
            .expect("runs")
    };
    let find = |doc: &serde_json::Value, id: &str| -> serde_json::Value {
        doc["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|d| d["code"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("no {id} in {doc:#}"))
    };

    let out = run(&["home", "status", "--json"]);
    assert_eq!(code(&out), 3, "{}", String::from_utf8_lossy(&out.stdout));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    find(&doc, "FG1012");
    assert_eq!(
        code(&run(&["home", "status"])),
        0,
        "the text form shows the path"
    );

    std::fs::write(root.join("VERSION"), "nope\n").expect("write");
    let out = run(&["home", "status", "--json"]);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let file = find(&doc, "FG5004")["location"]["file"]
        .as_str()
        .expect("file")
        .to_owned();
    assert!(file.contains('\u{fffd}'), "{file}");
}

#[test]
fn a_broken_home_is_described_with_findings_and_one_it_cannot_read_exits_3() {
    let s = Sample::without_home();
    let root = s.home.path().join("fastgate");
    assert_eq!(code(&s.run(&["home", "status"])), 0);
    std::fs::create_dir_all(&root).expect("mkdir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    }
    std::fs::write(root.join("VERSION"), "1 1\n").expect("version");
    std::fs::write(root.join("runs"), "a file where a folder belongs").expect("write");
    let (doc, out) = s.json(&["home", "status"]);
    assert_eq!(code(&out), 0, "a finding is a warning");
    assert_eq!(doc["diagnostics"][0]["code"], "FG5008");
    assert_eq!(doc["diagnostics"][0]["severity"], "warning");
    assert!(stderr(&s.run(&["home", "status"])).starts_with("warning[FG5008]: "));

    std::fs::remove_file(root.join("runs")).expect("rm");
    std::fs::remove_file(root.join("VERSION")).expect("rm");
    std::fs::remove_dir(&root).expect("rmdir");
    std::fs::write(&root, "the home is a file").expect("write");
    let (doc, out) = s.json(&["home", "status"]);
    assert_eq!(code(&out), 3, "the home cannot be read at all");
    let codes: Vec<_> = doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .map(|d| (d["code"].clone(), d["severity"].clone()))
        .collect();
    assert_eq!(
        codes,
        [(serde_json::json!("FG5008"), serde_json::json!("error"))],
        "one error, and no FG1999"
    );
}
