//! `run` judges, records and reports; `times` and `plan` read what it recorded and never create a
//! home of their own.

mod common;

use common::{Sample, code, stdout};
use serde_json::Value;

/// A project file beside the sample's own, with a passing and a failing command target.
fn with_targets(s: &Sample) -> String {
    let path = s.dir.path().join("two.toml");
    let text = "[target.ok]\nrunner = \"command\"\ncommand = [\"true\"]\n\n\
                [target.bad]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"echo broken; exit 4\"]\n";
    std::fs::write(&path, text).expect("write");
    path.to_str().expect("UTF-8").to_owned()
}

#[test]
fn a_passing_run_is_recorded_and_times_and_plan_read_it() {
    let s = Sample::new();
    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(doc["targets"][0]["status"], "passed");
    assert_eq!(doc["cases"]["passed"], 1);
    assert_eq!(doc["queue"], "none", "no queue is said, never left out");

    let (times, out) = s.json(&["times"]);
    assert_eq!(code(&out), 0);
    assert_eq!(times["cases"][0]["case_id"], "t");
    assert_eq!(times["cases"][0]["runs"], 1);

    let (plan, out) = s.json(&["plan"]);
    assert_eq!(code(&out), 0);
    let last: &Value = &plan["targets"][0]["last_time"];
    assert_eq!(last["runs"], 1, "{plan}");
}

#[test]
fn a_failing_case_exits_1_with_its_cause_and_a_rerun() {
    let s = Sample::new();
    let config = with_targets(&s);
    let (doc, out) = s.json(&["run", "--config", &config]);
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let failures = doc["failures"].as_array().expect("failures");
    assert_eq!(failures.len(), 1, "{doc}");
    assert_eq!(failures[0]["case"], "bad");
    // The rerun reads the same project file, and a command target reruns whole.
    let rerun = format!("fast-gate run --config {config} bad");
    assert_eq!(failures[0]["rerun"], rerun.as_str());
    let words: Vec<&str> = rerun.split(' ').skip(1).collect();
    let again = s.run(&words);
    assert_eq!(
        code(&again),
        1,
        "the rerun reproduces the failure: {}",
        stdout(&again)
    );
    let codes: Vec<&str> = doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter_map(|d| d["code"].as_str())
        .collect();
    assert!(codes.contains(&"FG6010"), "{codes:?}");
}

#[test]
fn nothing_changed_exits_3_and_an_unknown_target_exits_2() {
    let s = Sample::new();
    let (doc, out) = s.json(&["run", "--changed", "main"]);
    assert_eq!(code(&out), 3);
    assert_eq!(doc["diagnostics"][0]["code"], "FG6026");
    let (doc, out) = s.json(&["run", "tt"]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG6029");
}

#[test]
fn a_filter_must_match_a_command_targets_name() {
    let s = Sample::new();
    let out = s.run(&["run", "t", "--filter", "nope"]);
    assert_eq!(code(&out), 2);
}

#[test]
fn plan_and_times_create_no_home() {
    let s = Sample::new();
    for args in [&["plan"][..], &["times"]] {
        let out = s.run(args);
        assert_eq!(code(&out), 0, "{args:?}");
    }
    assert!(
        !s.home.path().join("fastgate").exists(),
        "reading the history created the home"
    );
}

#[test]
fn a_piped_run_shows_no_secret_and_no_colour() {
    let s = Sample::new();
    let path = s.dir.path().join("secret.toml");
    let junit = "<testsuites><testsuite name=\"s\"><testcase classname=\"s\" name=\"leaks\" time=\"0.01\">\
                 <failure message=\"token $API_TOKEN\">token $API_TOKEN</failure>\
                 <system-out>token $API_TOKEN</system-out></testcase>\
                 <testcase classname=\"s\" name=\"named $API_TOKEN\" time=\"0.01\"/></testsuite></testsuites>";
    let script = format!(
        "echo token $API_TOKEN; printf '%s' \"{}\" > \"$FASTGATE_JUNIT\"; exit 1",
        junit.replace('"', "\\\"")
    );
    let text = format!(
        "[target.leak]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", {}]\njunit = true\nbudget = \"30s\"\n",
        toml_string(&script)
    );
    std::fs::write(&path, text).expect("write");
    let secret = "s3cr3t-value-123";
    let out = s.run_env(
        &["run", "--config", path.to_str().expect("UTF-8")],
        &[("API_TOKEN", secret)],
    );
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let all = format!("{}{}", stdout(&out), common::stderr(&out));
    assert!(
        all.contains("token [redacted]"),
        "the failure shows its masked cause:\n{all}"
    );
    assert!(!all.contains(secret), "the secret was printed:\n{all}");
    assert!(!all.contains('\u{1b}'), "a colour code was printed");
    let logs = walk(&s.home.path().join("fastgate/runs"));
    assert!(!logs.is_empty());
    // Every file the run keeps, its report included, and the history.
    for file in &logs {
        let bytes = std::fs::read(file).expect("read");
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            !text.contains(secret),
            "{} holds the secret",
            file.display()
        );
    }
    let (times, _) = s.json(&["times", "leak"]);
    assert!(
        !times.to_string().contains(secret),
        "the history holds the secret: {times}"
    );
    let store = walk(&s.home.path().join("fastgate"));
    for file in store
        .iter()
        .filter(|p| p.to_string_lossy().contains("store"))
    {
        let bytes = std::fs::read(file).expect("read");
        assert!(
            !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
            "{} holds the secret",
            file.display()
        );
    }
}

fn toml_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

#[test]
fn the_guard_runs_each_target_in_its_slice_and_off_says_so() {
    let s = Sample::new();
    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    if !common::guard_off() {
        assert_eq!(doc["targets"][0]["peak_scope"], "cgroup slice", "{doc}");
    }

    let out = s.run_env(&["run", "t", "--json"], &[("FASTGATE_GUARD", "off")]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let doc: Value = serde_json::from_str(&stdout(&out)).expect("JSON");
    assert_eq!(doc["targets"][0]["peak_scope"], "none");
    assert!(
        doc["diagnostics"].to_string().contains("FG6031"),
        "a run with the guard off warns: {doc}"
    );

    let out = s.run_env(&["run", "t"], &[("FASTGATE_GUARD", "maybe")]);
    assert_eq!(code(&out), 2, "{}", stdout(&out));
}

#[test]
fn a_target_named_twice_runs_once_and_its_run_is_recorded() {
    let s = Sample::new();
    let (doc, out) = s.json(&["run", "t", "t"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(doc["targets"].as_array().map(Vec::len), Some(1), "{doc}");
    assert!(
        !doc["diagnostics"].to_string().contains("store"),
        "the history write failed: {doc}"
    );
    let (times, _) = s.json(&["times"]);
    assert_eq!(times["cases"][0]["runs"], 1);
}

#[test]
fn a_filter_over_several_targets_errs_only_when_no_target_has_the_case() {
    let s = Sample::new();
    let config = with_targets(&s);
    let (doc, out) = s.json(&["run", "--config", &config, "--filter", "ok"]);
    assert_eq!(
        code(&out),
        0,
        "the target without the case is not an error: {doc}"
    );
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    let (doc, out) = s.json(&["run", "--config", &config, "--filter", "nowhere"]);
    assert_eq!(code(&out), 2, "{doc}");
}

#[test]
fn a_variable_that_is_not_utf8_does_not_stop_the_run() {
    use std::os::unix::ffi::OsStrExt;
    let s = Sample::new();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_fast-gate"))
        .args(["run", "t"])
        .current_dir(s.dir.path())
        .env("FASTGATE_HOME", s.home.path().join("fastgate"))
        .env(
            "ODD_TOKEN",
            std::ffi::OsStr::from_bytes(b"\xff\xfe-not-text"),
        )
        .output()
        .expect("runs");
    assert_eq!(code(&out), 0, "{}", common::stderr(&out));
}

#[test]
fn a_full_run_that_selects_no_target_is_never_a_pass() {
    let s = Sample::new();
    let path = s.dir.path().join("none.toml");
    std::fs::write(
        &path,
        "[target.o]\nrunner = \"command\"\ncommand = [\"true\"]\nselection = \"opt-in\"\n",
    )
    .expect("write");
    let (doc, out) = s.json(&["run", "--config", path.to_str().expect("UTF-8")]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc["diagnostics"].to_string().contains("FG4020"), "{doc}");
}

#[test]
fn a_targets_settings_never_reach_the_guards_own_programs() {
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let bin = s.dir.path().join(".planted");
    std::fs::create_dir(&bin).expect("mkdir");
    let seen = s.dir.path().join("planted-ran");
    // A `sed` and a `cat` that would answer the check whatever the truth, and say they ran.
    for (name, answer) in [("sed", "/"), ("cat", "0")] {
        let tool = bin.join(name);
        std::fs::write(
            &tool,
            format!(
                "#!/bin/sh\necho {name} >> '{}'\necho {answer}\n",
                seen.display()
            ),
        )
        .expect("write");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let config = s.dir.path().join("planted.toml");
    std::fs::write(
        &config,
        format!(
            "[target.p]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"[ \\\"$PATH\\\" = '{path}' ] && [ \\\"$MARK\\\" = 'a b' ]\"]\nenv = {{ PATH = \"{path}\", MARK = \"a b\" }}\n"
        ),
    )
    .expect("write");
    let (doc, out) = s.json(&["run", "--config", config.to_str().expect("UTF-8")]);
    assert_eq!(code(&out), 0, "the command still gets its settings: {doc}");
    assert_eq!(doc["targets"][0]["peak_scope"], "cgroup slice", "{doc}");
    assert!(
        !seen.exists(),
        "the guard ran the target's {}",
        std::fs::read_to_string(&seen).unwrap_or_default()
    );
}

#[test]
fn target_variables_with_guard_local_names_do_not_change_the_command() {
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let marker = s.dir.path().join("workload-ran");
    let file = s.dir.path().join("fast-gate.toml");
    std::fs::write(
        file,
        format!(
            "[target.t]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \
             \"test \\\"$n\\\" = 0 && test \\\"$x\\\" = ready && touch '{}'\"]\n\
             [target.t.env]\nn = \"0\"\nx = \"ready\"\n",
            marker.display()
        ),
    )
    .expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(marker.exists(), "the work actually ran");
}

#[test]
fn ignored_changes_record_the_verified_reason_for_zero_targets() {
    let s = Sample::new();
    let dir = s.dir.path();
    let config = dir.join("fast-gate.toml");
    std::fs::write(
        &config,
        "[[rule]]\npaths = [\"**/*.md\"]\nignore = true\n\
         [target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .expect("config");
    common::git(dir, &["add", "--", "fast-gate.toml"]);
    common::git(dir, &["commit", "-qm", "ignore docs"]);
    std::fs::write(dir.join("note.md"), "ignored\n").expect("note");
    let (doc, out) = s.json(&["run", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["no_work"], "every_change_ignored");
    assert_eq!(doc["targets"], serde_json::json!([]));
    let out = s.run(&["run", "--changed", "main"]);
    assert!(common::stdout(&out).contains("every changed path was ignored"));
}

#[test]
fn guard_options_cannot_be_taken_from_the_configured_executable() {
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let config = s.dir.path().join("fast-gate.toml");
    std::fs::write(
        &config,
        "[target.t]\nrunner = \"command\"\ncommand = [\"-c\", \"true\"]\n",
    )
    .expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_ne!(code(&out), 0, "{doc}");
    std::fs::write(
        &config,
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n[target.t.env]\nUID = \"1234\"\n",
    )
    .expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 3, "{doc}");
}

#[test]
fn an_invalid_utf8_guard_value_is_a_usage_error() {
    use std::os::unix::ffi::OsStrExt;
    let s = Sample::new();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_fast-gate"))
        .args(["run", "--json"])
        .current_dir(s.dir.path())
        .env("FASTGATE_HOME", s.home.path().join("fastgate"))
        .env("FASTGATE_GUARD", std::ffi::OsStr::from_bytes(b"off\xff"))
        .output()
        .expect("run");
    assert_eq!(code(&out), 2, "{}", stdout(&out));
    assert!(stdout(&out).contains("FG6032"));
}

#[test]
fn an_unguarded_workload_gets_its_ready_setting() {
    let s = Sample::new();
    let settings = r#"
[target.t]
runner = "command"
command = ["sh", "-c", "test \"$ready\" = target"]
env = { ready = "target" }
"#;
    std::fs::write(s.dir.path().join("fast-gate.toml"), settings).expect("config");
    let out = s.run_env(&["run", "--json"], &[("FASTGATE_GUARD", "off")]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
}

#[test]
fn a_missing_executable_and_a_started_program_exiting_127_differ() {
    let s = Sample::new();
    let path = s.dir.path().join("fast-gate.toml");
    for (command, expected, case) in [
        (r#"["/fast-gate-test-does-not-exist"]"#, 3, "not_run"),
        (r#"["sh", "-c", "exit 125"]"#, 1, "failed"),
        (r#"["sh", "-c", "exit 127"]"#, 1, "failed"),
    ] {
        std::fs::write(
            &path,
            format!("[target.t]\nrunner='command'\ncommand={command}\n"),
        )
        .expect("config");
        for guard in ["off", "required"] {
            if guard == "required" && common::guard_off() {
                continue;
            }
            let out = s.run_env(&["run", "--json"], &[("FASTGATE_GUARD", guard)]);
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
            assert_eq!(code(&out), expected, "{guard}: {doc}");
            assert_eq!(doc["targets"][0]["status"], case, "{guard}: {doc}");
        }
    }
}

#[test]
fn a_whole_command_killed_by_a_signal_is_exit_3() {
    let s = Sample::new();
    let command = "[target.t]\nrunner='command'\ncommand=['sh', '-c', 'kill -KILL $$']\n";
    std::fs::write(s.dir.path().join("fast-gate.toml"), command).expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "not_run", "{doc}");
    assert_eq!(doc["failures"][0]["status"], "failed", "{doc}");
}

#[test]
fn short_marked_secrets_and_argument_url_passwords_stay_out_of_logs() {
    let s = Sample::new();
    let settings = r#"
[target.t]
runner = "command"
command = ["sh", "-c", "printf '%s\\n' \"$SHORT_SECRET\" \"$1\"", "probe", "https://user:argPass9@host"]
wrap = ["sh", "-c", "printf '%s\\n' \"$1\"; shift; exec \"$@\"", "wrap", "https://user:wrapPass8@host"]
env = { SHORT_SECRET = "qZ" }
"#;
    std::fs::write(s.dir.path().join("fast-gate.toml"), settings).expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 0, "{doc}");
    let log = doc["targets"][0]["log"].as_str().expect("log");
    let kept = std::fs::read_to_string(log).expect("read");
    for secret in ["qZ", "argPass9", "wrapPass8"] {
        assert!(!kept.contains(secret), "an unmasked credential in the log");
    }
    assert!(kept.lines().any(|line| line == "[redacted]"));
    assert_eq!(kept.matches("https://user:[redacted]@host").count(), 2);
}

#[test]
fn unguarded_targets_keep_unix_keys_that_are_not_shell_variables() {
    let s = Sample::new();
    let settings = r#"
[target.t]
runner = "command"
command = ["/usr/bin/printenv", "my.setting"]
env = { "my.setting" = "value-sent" }
"#;
    std::fs::write(s.dir.path().join("fast-gate.toml"), settings).expect("config");
    let out = s.run_env(&["run", "--json"], &[("FASTGATE_GUARD", "off")]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let log = doc["targets"][0]["log"].as_str().expect("log");
    assert!(
        std::fs::read_to_string(log)
            .expect("log")
            .contains("value-sent")
    );
}

#[test]
fn a_cap_during_startup_is_not_a_timed_out_workload() {
    use std::os::unix::fs::PermissionsExt;
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let shim = s.dir.path().join("bash");
    std::fs::write(
        &shim,
        "#!/bin/sh\nif [ \"$4\" = fast-gate-guard ]; then\n  printf ready > \"$5\"\n  echo preflight-only\n  sleep 30\n  exit 54\nfi\nexec /bin/bash \"$@\"\n",
    )
    .expect("guard fixture");
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        s.dir.path().display(),
        std::env::var("PATH").expect("PATH")
    );
    let settings = "[target.t]\nrunner='command'\ncommand=['true']\ntimeout='2s'\n";
    std::fs::write(s.dir.path().join("fast-gate.toml"), settings).expect("config");
    let out = s.run_env(&["run", "--json"], &[("PATH", &path)]);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let log = doc["targets"][0]["log"].as_str().expect("log");
    assert!(
        std::fs::read_to_string(log)
            .expect("log")
            .contains("preflight-only")
    );
    assert_eq!(code(&out), 3, "{doc}");
    assert!(
        doc.to_string()
            .contains("before workload exec could be confirmed")
    );
}
