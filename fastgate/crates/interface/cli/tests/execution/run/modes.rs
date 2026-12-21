//! The printed modes and the run's log: an agent through a pipe gets a few dense lines that end
//! with the log's path, a headless run prints nothing and its log takes every line, and `[log]`
//! sets where the log goes or turns it off.

use crate::common::{Sample, code, stderr, stdout};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The path the last line names, `log: <path>`.
fn named_log(out: &std::process::Output) -> PathBuf {
    let text = stdout(out);
    let last = text.lines().last().unwrap_or_default();
    PathBuf::from(
        last.strip_prefix("log: ")
            .unwrap_or_else(|| panic!("the last line names no log:\n{text}")),
    )
}

fn report_beside(log: &Path) -> Value {
    let report = std::fs::read(log.with_file_name("report.json")).expect("report.json");
    serde_json::from_slice(&report).expect("the report is JSON")
}

#[test]
fn a_pipe_gets_the_agent_lines_and_the_log_holds_the_whole_run() {
    let s = Sample::command_without_repo();
    let out = s.run(&["run", "t"]);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    let text = stdout(&out);
    // A folder outside git also gets the package check's line, which says it could not look.
    let lines: Vec<&str> = (text.lines())
        .filter(|line| !line.starts_with("vulnerabilities: unknown, the project is not in a git"))
        .collect();
    assert!(
        lines.len() <= 3,
        "a green run prints at most 3 lines:\n{text}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("fastgate run: green · 1 target · 1 case")),
        "{text}"
    );
    let log = named_log(&out);
    let written = std::fs::read_to_string(&log).expect("run.log");
    for want in [
        "start t",
        "pass t t",
        "end t: passed",
        "--- report ---",
        "report: ",
    ] {
        assert!(
            written.contains(want),
            "the log has no `{want}`:\n{written}"
        );
    }
    assert_eq!(report_beside(&log)["verdict"]["state"], "green");
    assert!(
        stderr(&out).is_empty(),
        "the log keeps the notes:\n{}",
        stderr(&out)
    );

    let out = s.run(&["run", "t", "--headless", "--agent"]);
    assert_eq!(code(&out), 0);
    assert!(
        stdout(&out).starts_with("fastgate run: "),
        "the last mode given wins:\n{}",
        stdout(&out)
    );
}

#[test]
fn a_red_run_names_its_failure_and_the_next_step_within_its_lines() {
    let s = Sample::new();
    let config = s.dir.path().join("two.toml");
    crate::common::write_project(
        &config,
        "[target.ok]\nrunner = \"command\"\ncommand = [\"true\"]\n\n\
         [target.bad]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"echo broken; exit 4\"]\n",
    )
    .expect("write");
    let out = s.run(&[
        "run",
        "--agent",
        "--config",
        config.to_str().expect("UTF-8"),
    ]);
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let text = stdout(&out);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines.len() < 30, "a red run prints under 30 lines:\n{text}");
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("fastgate run: red · 1 of 2 targets failed")),
        "{text}"
    );
    assert!(lines.iter().any(|l| l.starts_with("✗ bad bad")), "{text}");
    assert!(
        lines.iter().any(|l| l.starts_with("  rerun: fastgate run")),
        "{text}"
    );
    assert!(lines.iter().any(|l| l.starts_with("next: ")), "{text}");
    let written = std::fs::read_to_string(named_log(&out)).expect("run.log");
    assert!(written.contains("FAIL bad bad"), "{written}");
}

#[test]
fn command_failure_output_keeps_an_error_written_only_to_stderr() {
    let s = Sample::without_repo(
        "[target.t]\nrunner = 'command'\ncommand = ['sh', '-c', 'echo stderr-only >&2; exit 4']\n",
    );
    let out = s.run(&["run", "t", "--agent"]);
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let log = named_log(&out);
    let written = std::fs::read_to_string(&log).expect("run.log");
    assert!(written.contains("stderr-only"), "{written}");
    let saved = report_beside(&log);
    let full = saved["failure_output"]["cases"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(full.contains("stderr-only"), "{saved}");
}

fn command_failure(script: &str) -> (Sample, Value) {
    let argv = serde_json::json!(["sh", "-c", script]);
    let sample = Sample::without_repo(&format!(
        "[target.t]\nrunner = 'command'\ncommand = {argv}\n"
    ));
    let (doc, out) = sample.json(&["run", "t"]);
    assert_eq!(code(&out), 1, "{doc}");
    (sample, doc)
}

#[test]
fn failure_output_counts_both_streams_when_capture_and_report_limits_clip() {
    let (_sample, doc) = command_failure(
        r#"head -c 200000 /dev/zero | tr '\0' a; printf '\n'; head -c 200000 /dev/zero | tr '\0' b >&2; printf '\n' >&2; exit 1"#,
    );
    let details = &doc["failure_output"];
    let text = details["cases"][0]["text"].as_str().unwrap();
    let kept = text.strip_prefix("the command exited 1\n").unwrap();
    assert!(
        kept.bytes().all(|byte| matches!(byte, b'a' | b'b' | b'\n')),
        "a limit marker entered the captured text"
    );
    assert_eq!(details["bytes_dropped"], 400_002 - kept.len());
    assert!(details["bytes_dropped"].as_u64().unwrap() > 137_858);
}

#[test]
fn failure_output_does_not_charge_a_missing_final_newline() {
    for (written, ending, dropped) in [
        (131_072, "", 0),
        (131_073, "", 1),
        (131_072, "printf '\\n';", 1),
    ] {
        let (_sample, doc) = command_failure(&format!(
            r#"head -c {written} /dev/zero | tr '\0' a; {ending} exit 1"#,
        ));
        let details = &doc["failure_output"];
        let text = details["cases"][0]["text"].as_str().unwrap();
        let kept = text.strip_prefix("the command exited 1\n").unwrap();
        assert_eq!(kept.len(), 131_072);
        assert!(kept.bytes().all(|byte| byte == b'a'));
        assert_eq!(details["bytes_dropped"], dropped);
    }
}

#[test]
fn headless_prints_nothing_and_its_named_log_fills_as_the_run_goes() {
    let s = Sample::without_repo(
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n\n[log]\nenabled = false\n",
    );
    let log = s.home.path().join("fastgate/logs/now/run.log");
    let out = s.run(&[
        "run",
        "t",
        "--headless",
        "--log",
        log.to_str().expect("UTF-8"),
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        out.stdout.is_empty() && out.stderr.is_empty(),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    let written = std::fs::read_to_string(&log).expect("headless writes its log with [log] off");
    let first = written.lines().next().unwrap_or_default();
    assert!(
        first.starts_with("+0.") && first.contains("fastgate run "),
        "{written}"
    );
    assert!(written.contains("pass t t"), "{written}");
    let report = std::fs::read(log.with_file_name("run.report.json")).expect("the report");
    let report: Value = serde_json::from_slice(&report).expect("JSON");
    assert_eq!(report["log"]["path"], log.to_str().expect("UTF-8"));

    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["log"], Value::Null, "[log] off writes no log: {doc}");
    let out = s.run(&["run", "t", "--headless"]);
    assert_eq!(code(&out), 0);
    assert!(out.stdout.is_empty(), "{}", stdout(&out));
    assert_eq!(
        logs_in(&s.home.path().join("fastgate/logs")),
        2,
        "both headless runs log under the home with [log] off"
    );
}

/// The `run.log` files under `dir`.
fn logs_in(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| e.path())
        .map(|p| {
            if p.is_dir() {
                logs_in(&p)
            } else {
                usize::from(p.file_name().is_some_and(|n| n == "run.log"))
            }
        })
        .sum()
}

#[test]
fn the_log_folder_comes_from_config_and_config_show_says_where() {
    let s = Sample::new();
    let folder = s.home.path().join("fastgate/logs/configured");
    // The first run makes the home; the global config sits in it.
    assert_eq!(code(&s.run(&["run", "t"])), 0);
    std::fs::write(
        s.home.path().join("fastgate/fastgate.toml"),
        format!("[log]\ndir = \"{}\"\n", folder.display()),
    )
    .expect("write");
    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0, "{doc}");
    let run_id = doc["run_id"].as_str().expect("run ID");
    let log = folder.join(run_id).join("run.log");
    assert_eq!(doc["log"]["path"], log.to_str().expect("UTF-8"), "{doc}");
    assert!(log.is_file());
    // A cgroup measures the target's CPU when it has one; without one every share is unknown,
    // never 0.
    let target = &doc["targets"][0];
    let measured = target["peak_scope"] == "cgroup slice";
    for (doc, key) in [
        (target, "cpu_ms"),
        (target, "waiting_ms"),
        (target, "effective_width"),
        (target, "waiting_share"),
        (&doc, "effective_width"),
        (&doc, "waiting_share"),
    ] {
        assert_eq!(doc[key].is_number(), measured, "{key}: {doc}");
        assert!(measured || doc[key].is_null(), "{key}: {doc}");
    }
    assert_eq!(doc["estimate"]["targets"], 1, "{doc}");

    let (shown, out) = s.json(&["config", "show", "--effective"]);
    assert_eq!(code(&out), 0, "{shown}");
    let row = |key: &str| {
        shown["values"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|r| r["key"] == key)
            .cloned()
            .unwrap_or_else(|| panic!("no `{key}` in {shown}"))
    };
    assert_eq!(row("log.enabled")["value"], true);
    assert_eq!(row("log.dir")["value"], folder.to_str().expect("UTF-8"));
    assert_ne!(row("log.dir")["source"], row("log.enabled")["source"]);
}

#[test]
fn a_target_says_the_memory_it_held_on_average_where_a_cgroup_measures_it() {
    if std::env::var_os("FG_SAMPLE_PAYLOAD").is_some() {
        wait_for_memory_read();
        return;
    }
    let exe = serde_json::to_string(&std::env::current_exe().unwrap()).unwrap();
    let name = std::thread::current();
    let case = name.name().expect("test case");
    let target = format!(
        r#"[target.t]
runner = "command"
command = [{exe}, "--exact", "{case}"]
timeout = "20s"
[target.t.env]
FG_SAMPLE_PAYLOAD = "1"
"#
    );
    let s = Sample::new();
    crate::common::write_project(s.dir.path().join("fastgate.toml"), target).expect("write");
    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0, "{doc}");
    let target = &doc["targets"][0];
    if target["peak_scope"] != "cgroup slice" {
        assert!(target["average_bytes"].is_null(), "{target}");
        return;
    }
    assert!(s.dir.path().join("sampled").exists(), "{doc}");
    let average = target["average_bytes"].as_u64().expect("an average");
    let peak = target["peak_bytes"].as_u64().expect("a peak");
    assert!(average > 0 && average <= peak, "{average} of {peak}");
}

/// Sleep inside the command's scope until the sampler reads its parent target slice.
/// A missed reading fails at the command timeout. Unguarded commands have no slice.
fn wait_for_memory_read() {
    use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
    use std::mem::MaybeUninit;

    let Some(slice) = std::env::var_os("FASTGATE_SLICE") else {
        return;
    };
    let group = std::fs::read_to_string("/proc/self/cgroup").unwrap();
    let path = group
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .unwrap();
    let scope = Path::new("/sys/fs/cgroup").join(path);
    let target = scope.parent().unwrap();
    assert_eq!(target.file_name().unwrap(), slice);
    let events = inotify::init(CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&events, target.join("memory.current"), WatchFlags::ACCESS).unwrap();
    let mut buffer = [MaybeUninit::uninit(); 256];
    let mut reader = inotify::Reader::new(events, &mut buffer);
    assert!(reader.next().unwrap().events().contains(ReadFlags::ACCESS));
    std::fs::write("sampled", "").unwrap();
}

#[test]
fn out_of_area_log_settings_are_refused_before_work_starts() {
    let target = "[target.t]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"touch ran\"]\n";
    let s = Sample::new();
    let config = s.dir.path().join("fastgate.toml");
    crate::common::write_project(&config, target).unwrap();
    let outside = s.dir.path().join("outside.log");
    let result = s.run(&["run", "t", "--log", outside.to_str().unwrap()]);
    assert_eq!(code(&result), 3, "{}", stderr(&result));
    let allowed = s.home.path().join("fastgate/logs");
    assert!(stderr(&result).contains(allowed.to_str().unwrap()));
    assert!(stderr(&result).contains("must be a plain path beneath"));
    assert!(stderr(&result).contains("hint: run fastgate run --help"));
    assert!(!outside.exists() && !s.dir.path().join("ran").exists());

    crate::common::write_project(
        &config,
        format!("{target}\n[log]\ndir = \"{}\"\n", s.dir.path().display()),
    )
    .unwrap();
    let result = s.run(&["run", "t"]);
    assert_eq!(code(&result), 3, "{}", stderr(&result));
    assert!(stderr(&result).contains(allowed.to_str().unwrap()));
    assert!(stderr(&result).contains("must be a plain path beneath"));
    assert!(stderr(&result).contains("hint: run fastgate config explain log.dir"));
    assert!(!s.dir.path().join("ran").exists());
}
