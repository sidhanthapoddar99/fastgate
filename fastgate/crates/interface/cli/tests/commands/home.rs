//! `fastgate home status` on a missing, a relative and a newer home, and `fastgate home init`.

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
fn an_empty_or_relative_fastgate_home_exits_2() {
    let s = Sample::new();
    for (value, id) in [("", "FG5001"), ("rel/fg", "FG5009")] {
        let out = s.run_env(&["home", "status"], &[("FASTGATE_HOME", value)]);
        assert_eq!(code(&out), 2, "{value:?}");
        assert!(
            stderr(&out).starts_with(&format!("error[{id}]: ")),
            "{value:?}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn unset_fastgate_home_uses_home_and_creates_nothing() {
    let s = Sample::new();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_fastgate"))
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

/// macOS reaches every temporary folder through a link.
#[test]
fn a_home_reached_through_a_link_keeps_a_runs_explanation() {
    let s = crate::queue::sample();
    let linked = s.home.path().join("linked");
    std::os::unix::fs::symlink(s.home.path().join("fastgate"), &linked).expect("link");
    let args = ["run", "--json"];
    let out = crate::common::fixture::run(s.dir.path(), &linked, &args, &[]);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("a run document");
    assert_eq!(doc["cases"]["not_run"], 0, "{doc:#}");
    let said = doc["diagnostics"].to_string();
    assert!(!said.contains("could not be kept"), "{said}");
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
        std::process::Command::new(env!("CARGO_BIN_EXE_fastgate"))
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

#[test]
fn a_command_warns_about_a_machine_key_it_does_not_know_and_still_runs() {
    let s = Sample::new();
    let root = s.home.path().join("fastgate");
    std::fs::create_dir_all(&root).expect("mkdir");
    let config = root.join("fastgate.toml");
    std::fs::write(&config, "[reserve]\nmemory-flour = \"4GiB\"\n").expect("write");
    let (doc, out) = s.json(&["queue"]);
    assert_eq!(code(&out), 0, "{doc}");
    let warned = &doc["diagnostics"][0];
    assert_eq!(warned["severity"], "warning", "{doc}");
    assert!(
        warned["cause"].to_string().contains("memory-flour"),
        "{doc}"
    );
    assert!(stderr(&s.run(&["queue"])).starts_with("warning["));

    std::fs::write(&config, "[reserve]\nmemory-floor = \"much\"\n").expect("write");
    let (doc, out) = s.json(&["queue"]);
    assert_eq!(code(&out), 2, "a value it cannot use still stops it: {doc}");
}

#[test]
fn init_creates_the_home_once_and_replaces_nothing() {
    let s = Sample::without_home();
    let root = s.home.path().join("fastgate");
    let (doc, out) = s.json(&["home", "init"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(doc["home"]["created"], true);
    assert_eq!(doc["home"]["settings_created"], true);
    assert!(root.join("VERSION").is_file());

    let settings = root.join("fastgate.yaml");
    std::fs::write(&settings, "reserve:\n  cpu: 2\n").expect("write");
    let (doc, out) = s.json(&["home", "init"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(doc["home"]["created"], false);
    assert_eq!(doc["home"]["settings_created"], false);
    let kept = std::fs::read_to_string(&settings).expect("read");
    assert_eq!(kept, "reserve:\n  cpu: 2\n");

    let text = String::from_utf8(s.run(&["home", "init"]).stdout).expect("UTF-8");
    assert!(text.starts_with("fastgate "), "no logo in a pipe: {text}");
}

/// A home of an older fastgate has settings that a new file beside them would switch off.
#[test]
fn over_an_old_settings_file_init_writes_none_and_names_the_migration() {
    let s = Sample::without_home();
    let root = s.home.path().join("fastgate");
    std::fs::create_dir_all(&root).expect("mkdir");
    let old = "[reserve]\ncpu = \"2\"\n";
    std::fs::write(root.join("fastgate.toml"), old).expect("write");
    let (doc, out) = s.json(&["home", "init"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(doc["home"]["settings_created"], false);
    let said = &doc["diagnostics"][0];
    assert_eq!(said["code"], "FG2060", "{doc:#}");
    assert_eq!(said["next"], "fastgate config migrate --global", "{doc:#}");
    let kept = std::fs::read_to_string(root.join("fastgate.toml")).expect("read");
    assert_eq!(kept, old);
    assert!(!root.join("fastgate.yaml").exists());
}

/// A build that people install does not read the old settings, and never runs as if there were none.
#[test]
fn a_release_stops_at_old_settings_and_names_the_migration() {
    let s = Sample::without_home();
    let root = s.home.path().join("fastgate");
    std::fs::create_dir_all(&root).expect("mkdir");
    std::fs::write(root.join("fastgate.toml"), "[reserve]\ncpu = \"2\"\n").expect("write");
    let args = ["queue", "--json"];
    let old = s.run_env(&args, &[]);
    assert_eq!(code(&old), 0, "{}", stderr(&old));
    let release = s.run_env(&args, &[("FG_TEST_OLD_FORM", "refuse")]);
    let doc: serde_json::Value = serde_json::from_slice(&release.stdout).expect("JSON");
    assert_eq!(code(&release), 2, "{doc:#}");
    let said = &doc["diagnostics"][0];
    assert_eq!(said["code"], "FG2060", "{doc:#}");
    assert_eq!(said["next"], "fastgate config migrate --global", "{doc:#}");
}
