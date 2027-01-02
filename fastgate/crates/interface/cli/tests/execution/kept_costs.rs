//! What a command leaves in the history: one row for the command, its targets' costs and the
//! causes of its failures, equal to what its report printed.

use super::{UNIT, checks};
use crate::common::{Sample, code, commit, stderr, stdout};
use serde_json::Value;
use std::fs;

/// The rows `sql` gives, each with its columns joined by `|`, as text.
fn rows(sample: &Sample, sql: &str) -> Vec<String> {
    let reader = fastgate_analytics::timings::open_reader_at(&sample.home.path().join("fastgate"))
        .expect("the history opens")
        .expect("a history");
    let connection = reader.connection();
    let mut statement = connection.prepare(sql).expect(sql);
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .expect(sql);
    rows.map(|row| row.expect("a text row")).collect()
}

/// What a check that passes says of itself.
const PASSES: &str = "type: test, run: ['true'], reads: []";

/// One target fails, two are cancelled for it, and one could never run.
#[test]
fn only_a_target_with_a_fault_of_its_own_is_kept_as_a_failure() {
    let sample = Sample::new();
    let slow = "type: test, run: [sh, -c, sleep 30], reads: []";
    checks(
        &sample,
        &format!(
            "  bad: {{ type: test, run: [sh, -c, sleep 0.3; exit 1], reads: [] }}\n  \
             slow-a: {{ {slow} }}\n  slow-b: {{ {slow} }}\n"
        ),
    );
    let (doc, out) = sample.json(&["run", "--only", "tests", "--json"]);
    assert_eq!(code(&out), 1, "{doc}");
    let failures = "SELECT f.target || '|' || f.status || '|' || c.cause FROM command_failure f
        JOIN failure_cause c USING (cause_key)";
    assert_eq!(
        rows(&sample, failures),
        ["api.bad|failed|the command exited 1"],
        "{doc}"
    );
    let gone = "type: test, run: [no-such-program-x], reads: []";
    checks(
        &sample,
        &format!("  good: {{ {PASSES} }}\n  gone: {{ {gone} }}\n"),
    );
    let (doc, out) = sample.json(&["run", "--only", "tests", "--json", "--no-fail-fast"]);
    assert_eq!(code(&out), 3, "{doc}");
    let kept = rows(&sample, &format!("{failures} WHERE f.target <> 'api.bad'"));
    let [gone] = kept.as_slice() else {
        panic!("{kept:?}: {doc}");
    };
    assert!(
        gone.starts_with("api.gone|not_run|`no-such-program-x` could not be executed"),
        "{gone}"
    );
}

#[test]
fn a_runs_row_holds_the_numbers_its_report_printed() {
    let sample = Sample::new();
    let bad = "type: test, run: [sh, -c, echo boom; exit 1], reads: []";
    checks(
        &sample,
        &format!("  good: {{ {PASSES} }}\n  bad: {{ {bad} }}\n"),
    );
    let both = ["api.good", "api.bad"];
    let (doc, out) = sample.json(
        &[
            &["run", "--only", "tests", "--json", "--no-fail-fast"],
            &both[..],
        ]
        .concat(),
    );
    assert_eq!(code(&out), 1, "{doc}");
    let whole = doc["verdict"]["elapsed_ms"].as_u64().expect("elapsed");
    assert_eq!(
        rows(
            &sample,
            "SELECT id || '|' || command || '|' || exit || '|' || (whole_ns / 1000000) FROM command_run"
        ),
        [format!(
            "{}|run|1|{whole}",
            doc["run_id"].as_str().expect("id")
        )]
    );
    let parts = "SELECT CAST(waited_ns + ready_ns + built_ns + tested_ns + finished_ns - whole_ns \
                 AS TEXT) FROM command_run WHERE parts_reason IS NULL";
    assert_eq!(rows(&sample, parts), ["0"]);
    let mut reported: Vec<String> = doc["targets"]
        .as_array()
        .expect("targets")
        .iter()
        .map(|t| {
            let text = |key: &str| match &t[key] {
                Value::String(text) => text.clone(),
                Value::Null => "unknown".into(),
                number => number.to_string(),
            };
            format!(
                "{}|{}|{}",
                text("name"),
                text("status"),
                text("write_bytes")
            )
        })
        .collect();
    reported.sort();
    assert_eq!(
        rows(
            &sample,
            "SELECT target || '|' || status || '|' || ifnull(write_bytes, 'unknown') \
             FROM command_target ORDER BY target"
        ),
        reported
    );
    assert_eq!(
        rows(
            &sample,
            "SELECT target || '|' || status FROM command_failure"
        ),
        ["api.bad|failed"]
    );
    assert_eq!(
        rows(
            &sample,
            "SELECT target || '|' || runs || '|' || failed FROM target_day ORDER BY target"
        ),
        ["api.bad|1|1", "api.good|1|0"]
    );
    the_document_says_the_same(&sample, &doc);
}

fn each_target_agrees(run: &Value, report: &Value) {
    for target in report["targets"].as_array().expect("targets") {
        let shown = run["targets"]
            .as_array()
            .expect("targets")
            .iter()
            .find(|shown| shown["target"] == target["name"])
            .expect("the target");
        assert_eq!(shown["status"], target["status"]);
        let wall = target["wall_ms"].as_f64().expect("a time");
        assert_eq!(shown["wall_ms"], wall as u64);
        match target["write_bytes"].as_u64() {
            Some(bytes) => assert_eq!(shown["writes"]["bytes"], bytes),
            None => assert_eq!(shown["writes"]["state"], "unknown"),
        }
    }
}

/// `fastgate status --machine --json` against the report of the one command kept.
fn the_document_says_the_same(sample: &Sample, report: &Value) {
    let (doc, out) = sample.json(&["status", "--machine"]);
    assert_eq!(code(&out), 0, "{doc}");
    let commands = &doc["status"]["commands"];
    let [run] = commands["runs"].as_array().expect("runs").as_slice() else {
        panic!("one command: {commands:#}");
    };
    assert_eq!(run["id"], report["run_id"]);
    assert_eq!(run["result"], "failed");
    assert_eq!(run["whole_ms"], report["verdict"]["elapsed_ms"]);
    let parts = ["waited", "ready", "built", "tested", "finished"]
        .map(|part| run["parts"][format!("{part}_ms")].as_u64().expect("a part"));
    assert_eq!(Some(parts.iter().sum()), run["whole_ms"].as_u64());
    each_target_agrees(run, report);
    assert_eq!(commands["causes"][0]["now"], "failing");
    assert_eq!(commands["causes"][0]["target"], "api.bad");
    assert_eq!(commands["days"][0]["failed"], 1);
    // The day keeps its times as counts per bucket, each about 2 % wide and told as its middle.
    let [time] = commands["days"][0]["whole"]
        .as_array()
        .expect("times")
        .as_slice()
    else {
        panic!("one time: {commands:#}");
    };
    let whole = run["whole_ms"].as_u64().expect("a time");
    assert_eq!(time["n"], 1);
    let told = time["ms"].as_u64().expect("a time");
    assert!(told.abs_diff(whole) <= whole / 50 + 1, "{told} for {whole}");
    let sum = |key: &str, of: &Value| -> u64 {
        let rows = of.as_array().expect("rows").iter();
        rows.filter_map(|row| row[key].as_u64()).sum()
    };
    assert_eq!(
        sum("write_bytes", &commands["targets"]),
        sum("write_bytes", &report["targets"])
    );
}

#[test]
fn a_run_with_a_broken_config_is_kept_under_the_project_it_had() {
    let sample = Sample::new();
    let good = format!("paths: ['**']\ncustom:\n{UNIT}");
    let named = ("fastgate.yaml", "id: named\n");
    sample.config(&[named, ("boundaries/api.yaml", &good)]);
    assert_eq!(code(&sample.run(&["run", "api.unit"])), 0);
    let broken = format!("{good}colour: red\n");
    sample.config(&[named, ("boundaries/api.yaml", &broken)]);
    assert_eq!(code(&sample.run(&["run", "api.unit"])), 2);
    // A command line the parser refuses never was a run.
    assert_eq!(code(&sample.run(&["run", "--no-such-flag"])), 2);
    assert_eq!(
        rows(
            &sample,
            "SELECT project || '|' || exit FROM command_run ORDER BY started_ms"
        ),
        ["named|0", "named|2"]
    );
    let causes = rows(
        &sample,
        "SELECT f.status || '|' || c.location || '|' || c.cause FROM command_failure f \
         JOIN failure_cause c USING (cause_key)",
    );
    assert!(
        causes.len() == 1
            && causes[0].starts_with("not_run|")
            && causes[0].contains(".fastgate/boundaries/api.yaml:4")
            && causes[0].contains("colour"),
        "{causes:?}"
    );
}

#[test]
fn a_secret_a_failing_test_prints_never_reaches_the_history() {
    let sample = Sample::new();
    let prints = "run: [sh, -c, 'echo \"token $API_TOKEN\"; exit 1']";
    checks(
        &sample,
        &format!("  unit: {{ type: test, {prints}, reads: [] }}\n"),
    );
    let secret = "s3cr3t-value-9f31";
    let out = sample.run_env(&["run", "api.unit"], &[("API_TOKEN", secret)]);
    assert_eq!(code(&out), 1);
    let home = sample.home.path().join("fastgate");
    for entry in fs::read_dir(home).expect("home").flatten() {
        if entry.file_type().expect("type").is_file() {
            let bytes = fs::read(entry.path()).expect("read");
            let found = bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
            assert!(!found, "{}", entry.path().display());
        }
    }
}

#[test]
fn a_run_keeps_how_it_was_asked_for_and_the_memory_it_got() {
    if crate::common::guard_off() {
        return;
    }
    let sample = Sample::new();
    checks(&sample, UNIT);
    let secret = "s3cr3t-value-9f31";
    let env = [("API_TOKEN", secret)];
    let out = sample.run_env(&["run", "api.unit", "--agent", "--case-limit", "50s"], &env);
    assert_eq!(code(&out), 0, "{out:?}");
    let asked = "SELECT args FROM command_run ORDER BY rowid DESC LIMIT 1";
    assert_eq!(
        rows(&sample, asked),
        [r#"["api.unit","--agent","--case-limit","50s"]"#]
    );
    let granted = "SELECT (grant_bytes > 0) || '|' || (grant_threads > 0) FROM command_run
         ORDER BY rowid DESC LIMIT 1";
    assert_eq!(rows(&sample, granted), ["1|1"]);
    let doc = sample.json(&["status", "--machine"]).0;
    let run = &doc["status"]["commands"]["runs"][0];
    assert_eq!(run["args"][1], "--agent", "{run}");
    assert!(run["grant_bytes"].is_u64(), "{run}");
    assert!(run["grant_threads"].is_u64(), "{run}");
    sample.run_env(&["run", "api.unit", "--filter", secret], &env);
    let filtered = r#"["api.unit","--filter","[redacted]"]"#;
    assert_eq!(rows(&sample, asked), [filtered]);
}

#[test]
fn a_run_of_several_filters_keeps_each_of_them() {
    let sample = Sample::new();
    checks(
        &sample,
        &format!("  alpha: {{ {PASSES} }}\n  beta: {{ {PASSES} }}\n"),
    );
    let out = sample.run(&["run", "--filter", "alpha", "--filter", "beta"]);
    assert_eq!(code(&out), 0, "{out:?}");
    let asked =
        "SELECT ifnull(filter, '') || '|' || args FROM command_run ORDER BY rowid DESC LIMIT 1";
    assert_eq!(
        rows(&sample, asked),
        [r#"--filter alpha --filter beta|["--filter","alpha","--filter","beta"]"#]
    );
}

#[test]
fn a_secret_in_a_refused_override_never_reaches_the_history() {
    let sample = Sample::new();
    checks(&sample, UNIT);
    sample.run_env(&["run", "api.unit"], &[]);
    for set in [
        "apx.env.API_TOKEN=s3cr3t-value-9f31",
        "api.env[0]=s3cr3t-value-9f31",
    ] {
        let out = sample.run_env(&["run", "api.unit", "--set", set], &[]);
        assert_eq!(code(&out), 2, "{out:?}");
        let said = format!("{}{}", stdout(&out), stderr(&out));
        assert!(!said.contains("s3cr3t"), "{said}");
    }
    let kept = rows(
        &sample,
        "SELECT cause FROM failure_cause UNION ALL SELECT ifnull(args, '') FROM command_run",
    );
    assert!(kept.iter().any(|row| row.contains("env")), "{kept:?}");
    assert!(!kept.concat().contains("s3cr3t"), "{kept:?}");
}

#[test]
fn a_gate_is_one_row_with_its_steps_beside_its_targets() {
    if crate::common::guard_off() {
        return;
    }
    let sample = crate::analysis::gate::fixture();
    for _ in 0..2 {
        // Without it the second gate answers from passes and asks for no share of the machine.
        let (doc, out) = sample.json(&["run", "--no-cache", "--json"]);
        assert_eq!(code(&out), 0, "{doc}");
    }
    let commands = rows(
        &sample,
        "SELECT command || '|' || exit || '|' || ifnull(parts_reason, 'whole') FROM command_run",
    );
    assert_eq!(commands, ["gate|0|whole", "gate|0|whole"]);
    assert_eq!(
        rows(
            &sample,
            "SELECT DISTINCT kind || '|' || target FROM command_target ORDER BY kind, target"
        ),
        [
            "check|check",
            "lint|lint",
            "test|app.tests",
            "typecheck|typecheck"
        ]
    );
    assert_eq!(
        rows(
            &sample,
            "SELECT DISTINCT args || '|' || (grant_bytes > 0 AND grant_threads > 0) FROM command_run"
        ),
        [r#"["--all","--no-cache","--json","--json"]|1"#],
        "as they were given, and the fixture adds one of its own"
    );
    let timed = "SELECT kind FROM command_target WHERE start_ns IS NULL OR end_ns < start_ns";
    assert_eq!(
        rows(&sample, timed),
        [""; 0],
        "each has its place on the time line"
    );
}

/// The history only serves later commands, so the answer comes first and one write follows it. That
/// write brings the times of the tests in the gate too.
#[test]
fn a_gate_says_its_verdict_while_another_program_holds_the_history() {
    use crate::common::busy::{piped, until_output};
    if crate::common::guard_off() {
        return;
    }
    let sample = crate::analysis::gate::fixture();
    let (doc, out) = sample.json(&["run", "--no-cache", "--json"]);
    assert_eq!(code(&out), 0, "{doc}");
    let located = fastgate_store::Located {
        path: sample.home.path().join("fastgate"),
        source: fastgate_store::Source::Variable,
    };
    let home = fastgate_store::Home::open(&located).expect("the home");
    let mut store = fastgate_analytics::Store::open(&home).expect("the history");
    let mut command = sample.kept_command();
    command.args(["run", "--no-cache"]);
    // The lock is let go when the verdict was read. A gate that writes first gives up on it before,
    // and its row is missing then.
    let gate = store
        .batch(|_| {
            let mut gate = piped(&mut command);
            let mut output = gate.stdout.take().expect("its output");
            until_output(&mut gate, &mut output, "the verdict", |bytes| {
                String::from_utf8_lossy(bytes).contains("fastgate run: green")
            });
            gate.stdout = Some(output);
            Ok(gate)
        })
        .expect("the lock");
    assert!(gate.wait_with_output().expect("its end").status.success());
    let kept = "SELECT (SELECT count(*) FROM command_run) || '|' || count(*) FROM target_run
        WHERE target = 'app.tests'";
    assert_eq!(rows(&sample, kept), ["2|2"], "both gates and their tests");
}

/// Runs the three targets twice and gives the fixture, where the second run reuses every pass, or
/// runs each again as a sample when `draw` is set.
fn twice(draw: bool) -> super::stage_timers::Fixture {
    let fixture = super::stage_timers::Fixture::new();
    let marks = tempfile::tempdir().expect("temp");
    let file = marks.path().join("draw");
    let env = [("FG_TEST_DRAW_SAMPLES", file.to_str().expect("UTF-8"))];
    fixture.run_json(&[], &env);
    if draw {
        fs::write(&file, "").expect("draw every sample");
    }
    let second = fixture.run_json(&[], &env);
    for target in second["targets"].as_array().expect("targets") {
        assert_eq!(target["cache"]["state"] == "sampled", draw, "{second}");
    }
    fixture
}

const DAY: &str = "SELECT target || '|' || runs || '|' || reused FROM target_day ORDER BY target";

#[test]
fn a_reused_pass_is_kept_apart_with_the_time_of_the_run_that_earned_it() {
    let fixture = twice(false);
    let reused = rows(
        &fixture.sample,
        "SELECT r.target || '|' || (r.saved_ns = t.wall_ns) FROM command_reused r \
         JOIN command_target t ON t.target = r.target \
         ORDER BY r.target",
    );
    assert_eq!(reused, ["alpha.unit|1", "beta.unit|1", "gamma.unit|1"]);
    let built = rows(
        &fixture.sample,
        "SELECT DISTINCT CAST(built_ns > 0 AS TEXT) FROM command_run WHERE id IN \
         (SELECT command_id FROM command_target)",
    );
    assert_eq!(built, ["1"], "the first run built its targets");
    assert_eq!(
        rows(&fixture.sample, DAY),
        ["alpha.unit|1|1", "beta.unit|1|1", "gamma.unit|1|1"]
    );
}

#[test]
fn a_pass_run_again_as_a_sample_is_a_run_and_saved_nothing() {
    let fixture = twice(true);
    let saved = "SELECT CAST(count(*) AS TEXT) FROM command_reused";
    assert_eq!(rows(&fixture.sample, saved), ["0"]);
    assert_eq!(
        rows(&fixture.sample, DAY),
        ["alpha.unit|2|0", "beta.unit|2|0", "gamma.unit|2|0"]
    );
}

#[test]
fn a_kept_cause_shows_no_secret_of_the_failure_it_came_from() {
    let secret = "s3cr3t-value-123";
    let sample = Sample::new();
    let unit = "  unit: { type: test, run: [sh, leaks.sh], reads: [], report: junit }\n";
    checks(&sample, unit);
    let script = r#"cat > "$FASTGATE_JUNIT" <<END
<testsuites><testsuite name="s"><testcase classname="s" name="case $API_TOKEN" time="0.01">
<failure message="token $API_TOKEN">panicked at src/$API_TOKEN.rs:3:4:
refused $API_TOKEN</failure></testcase></testsuite></testsuites>
END
exit 1
"#;
    fs::write(sample.dir.path().join("leaks.sh"), script).expect("script");
    let (doc, out) = sample.json_env(&["run", "api.unit"], &[("API_TOKEN", secret)]);
    assert_eq!(code(&out), 1, "{doc}");
    let kept = rows(
        &sample,
        "SELECT coalesce(c.location, '') || '|' || c.cause || '|' || f.case_id || '|' || f.same_cases
         FROM command_failure f JOIN failure_cause c USING (cause_key)",
    );
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].contains("[redacted]"), "{kept:?}");
    assert!(!kept[0].contains(secret), "{kept:?}");
}

/// How long an agent writes after its last save is what an early build could use. No uncommitted file
/// is something else than nobody knows.
#[test]
fn a_run_keeps_its_uncommitted_files_and_when_the_newest_was_saved() {
    let sample = Sample::new();
    let good = "  good: { type: test, run: [sleep, '1'], reads: [] }\n";
    checks(&sample, good);
    commit(sample.dir.path(), "all");
    let saved = "SELECT ifnull(started_ms - saved_ms, 'none') || '' FROM command_run \
                 ORDER BY started_ms DESC LIMIT 1";
    let files = "SELECT ifnull(uncommitted, 'unknown') || '' FROM command_run \
                 ORDER BY started_ms DESC LIMIT 1";
    let (doc, _) = sample.json(&["run", "--only", "tests", "--json"]);
    assert_eq!(rows(&sample, saved), ["none"], "{doc}");
    assert_eq!(rows(&sample, files), ["0"], "a clean checkout: {doc}");
    for (name, age) in [("older.txt", 90), ("newest.txt", 30)] {
        let file = fs::File::create(sample.dir.path().join(name)).expect("a file");
        let time = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
        file.set_modified(time).expect("its time");
    }
    let (doc, _) = sample.json(&["run", "--only", "tests", "--json"]);
    let age: i64 = rows(&sample, saved)[0].parse().expect("a number");
    assert!((29_000..45_000).contains(&age), "{age}: {doc}");
    assert_eq!(rows(&sample, files), ["2"], "{doc}");
}

/// Why no earlier pass answered, as the run's own report says it.
#[test]
fn a_run_keeps_why_each_target_ran() {
    let sample = Sample::new();
    let unit = "  unit: { type: test, run: [sh, one.sh], reads: [], report: junit }\n";
    checks(&sample, unit);
    let script = r#"echo '<testsuites><testsuite name="s"><testcase classname="s" name="one" time="0.01"/></testsuite></testsuites>' > "$FASTGATE_JUNIT""#;
    fs::write(sample.dir.path().join("one.sh"), script).expect("script");
    fs::write(sample.dir.path().join("read.txt"), "one").expect("a file");
    commit(sample.dir.path(), "all");
    let last = |args: &[&str]| {
        let (doc, out) = sample.json(args);
        assert_eq!(code(&out), 0, "{doc}");
        let why = "SELECT ifnull(why_ran, 'none') || '|' || ifnull(ran_changed, '') FROM command_target \
                   ORDER BY rowid DESC LIMIT 1";
        (rows(&sample, why).remove(0), doc)
    };
    let (first, doc) = last(&["run", "api.unit"]);
    assert_eq!(first, "first|", "{doc}");
    fs::write(sample.dir.path().join("read.txt"), "two").expect("a file");
    let (changed, doc) = last(&["run", "api.unit"]);
    assert_eq!(changed, "changed|files", "{doc}");
    let (asked, doc) = last(&["run", "api.unit", "--no-cache"]);
    assert_eq!(
        asked, "none|",
        "it looked for no pass, and its words say so: {doc}"
    );
}
