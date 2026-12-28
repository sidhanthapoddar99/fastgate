//! A check over several projects runs in parts, one for each project. Every part has its own log and
//! its own cases, and one history over them.

use crate::common::{self, LIGHT_JOBS, Sample, fixture};
use serde_json::{Value, json};
use std::fs;

/// The one test of each project. Its script starts in the main folder.
const TEST: &str = "#[test]\nfn runs() {\n    \
    let script = [\"-c\", \"cd .. && . \\\"./$0/run.sh\\\"\", env!(\"CARGO_PKG_NAME\")];\n    \
    let ran = std::process::Command::new(\"sh\").args(script).status();\n    \
    assert!(ran.expect(\"the shell starts\").success());\n}\n";

/// A project whose check `split.mix` has one part for each of `parts`: the folder of a Rust package,
/// and the script that is its one test. `others` are more files of the config.
pub(in crate::execution) fn split(parts: &[(&str, &str)], others: &[(&str, &str)]) -> Sample {
    let folders: Vec<_> = parts.iter().map(|(name, _)| format!("{name}/**")).collect();
    let boundary = format!(
        "language: rust\npaths: {}\nlint: false\nformat: false\ntypecheck: false\nlimit: 90s\n\
         test: {{ mix: {{ parallel: false }} }}\n",
        json!(folders)
    );
    let config = [&[("boundaries/split.yaml", boundary.as_str())][..], others].concat();
    let sample = Sample::with_config(&config);
    sample.write(".gitignore", "target/\n");
    for (name, script) in parts {
        let package = format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n");
        sample.write(&format!("{name}/Cargo.toml"), &package);
        sample.write(&format!("{name}/src/lib.rs"), TEST);
        sample.write(&format!("{name}/run.sh"), &format!("{script}\n"));
        fixture::lock(&sample.dir.path().join(name), name);
    }
    sample
}

/// Runs fastgate with the machine's own Rust tools, and gives its report and exit.
fn ask(sample: &Sample, args: &[&str]) -> (Value, i32) {
    let mut command = sample.kept_command();
    command.args(args).arg("--json").envs([LIGHT_JOBS]);
    common::document(&command.output().expect("the binary runs"))
}

fn parts(doc: &Value) -> &Value {
    &doc["targets"][0]["parts"]
}

#[test]
fn a_clipped_output_names_the_log_of_its_part() {
    let long = "printf 'panicked at foo.rs:1:\\nboom\\nstack backtrace:\\n'\n\
                head -c 140000 /dev/zero | tr '\\0' x\nprintf '\\n'\nexit 1";
    let sample = split(&[("long", long), ("short", "true")], &[]);
    let (doc, exit) = ask(&sample, &["run", "split.mix"]);
    assert_eq!(exit, 1, "{doc}");
    let part_log = parts(&doc)[0]["log"].as_str().expect("the part's log");
    let run_log = doc["log"]["path"].as_str().expect("the run's log");
    let run_log = fs::read_to_string(run_log).expect("read the run's log");
    let named = run_log.contains(&format!("part log: {part_log}"));
    assert!(named, "run log never named {part_log}");
}

#[test]
fn a_cargo_build_failure_blocks_later_parts_even_with_the_opt_out() {
    let sample = split(&[("bad", "true"), ("good", "touch good.ran")], &[]);
    sample.machine("cpu=1");
    let source = "compile_error!(\"compound fixture compiler failure\");\n";
    sample.write("bad/src/lib.rs", source);
    let (doc, exit) = ask(&sample, &["run", "split.mix", "--no-fail-fast"]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["verdict"]["state"], "red", "{doc}");
    assert!(doc["verdict"]["first_failure"].is_null(), "{doc}");
    let part = &parts(&doc)[0];
    assert_eq!(part["status"], "failed", "{doc}");
    assert_ne!(part["log"], doc["targets"][0]["log"], "{doc}");
    let fix = json!({"kind": "fix", "location": "bad/src/lib.rs:1:1"});
    assert_eq!(doc["next_action"], fix, "{doc}");
    let log = part["log"].as_str().expect("the failed part's build log");
    let log = fs::read_to_string(log).expect("read the part's build log");
    assert!(log.contains("compound fixture compiler failure"), "{log}");
    assert_eq!(parts(&doc)[1]["status"], "not_run", "{doc}");
    assert_eq!(parts(&doc)[1]["reason"], "build_failure", "{doc}");
    assert!(!sample.dir.path().join("good.ran").exists());
}

#[test]
fn an_exact_case_matches_only_the_named_part_and_retains_its_scoped_id() {
    let sample = split(&[("first", "touch first.ran"), ("second", "true")], &[]);
    let case = "split.mix-second::second runs";
    let (doc, exit) = ask(&sample, &["run", "split.mix", "--case", case]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(parts(&doc)[0]["status"], "filtered", "{doc}");
    assert!(!sample.dir.path().join("first.ran").exists());
    let (history, _) = ask(&sample, &["times", "split.mix"]);
    assert_eq!(history["cases"][0]["case_id"], case, "{history}");
}

#[test]
fn a_failed_exact_case_keeps_unselected_parts_filtered() {
    let sample = split(&[("first", "exit 1"), ("second", "touch second.ran")], &[]);
    let case = "split.mix-first::first runs";
    let (doc, exit) = ask(&sample, &["run", "split.mix", "--case", case]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(parts(&doc)[1]["status"], "filtered", "{doc}");
    assert!(doc["stopped"]["untouched_parts"].is_null(), "{doc}");
    assert!(!sample.dir.path().join("second.ran").exists());
}

#[test]
fn the_same_case_name_in_two_parts_keeps_two_histories() {
    let sample = split(&[("a", "true"), ("b", "true")], &[]);
    for part in ["a", "b"] {
        let package = "[package]\nname = 'same'\nversion = '0.1.0'\nedition = '2024'\n";
        sample.write(&format!("{part}/Cargo.toml"), package);
        sample.write(&format!("{part}/src/lib.rs"), "#[test]\nfn runs() {}\n");
        fixture::lock(&sample.dir.path().join(part), "same");
    }
    let (doc, exit) = ask(&sample, &["run", "split.mix"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    let (history, _) = ask(&sample, &["times", "split.mix"]);
    let cases = history["cases"].as_array().expect("case histories");
    let ids: Vec<_> = cases.iter().map(|case| &case["case_id"]).collect();
    assert_eq!(ids.len(), 2, "{history}");
    for id in ["split.mix-a::same runs", "split.mix-b::same runs"] {
        assert!(ids.contains(&&json!(id)), "{history}");
    }
}

/// Runs the check of two parts that each wait for the other one, so both are at work at once. They
/// end with these scripts.
fn at_once(ends: [&str; 2], args: &[&str], settings: &str) -> (Sample, Value, i32) {
    let waits = |own: &str, peer: &str| {
        format!("touch {own}.ready\nuntil test -f {peer}.ready; do sleep .02; done\n")
    };
    let first = format!(
        "trap 'touch first.finished' EXIT\n{}{}",
        waits("first", "second"),
        ends[0]
    );
    let second = waits("second", "first") + ends[1];
    let both = [("first", first.as_str()), ("second", second.as_str())];
    let sample = split(&both, &[("fastgate.yaml", settings)]);
    sample.machine("cpu=2");
    let (doc, exit) = ask(&sample, &[&["run", "split.mix"][..], args].concat());
    for part in ["first", "second"] {
        let ready = sample.dir.path().join(format!("{part}.ready"));
        assert!(ready.is_file(), "`{part}` never started: {doc:#}");
    }
    (sample, doc, exit)
}

#[test]
fn independent_parts_overlap_and_keep_a_single_parent_history() {
    let (sample, doc, exit) = at_once(["true", "true"], &[], "");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    let parts = parts(&doc);
    assert_eq!(parts[0]["name"], "split.mix-first", "{doc}");
    assert_eq!(parts[1]["name"], "split.mix-second", "{doc}");
    assert_ne!(parts[0]["log"], parts[1]["log"], "{doc}");
    let target = &doc["targets"][0];
    assert_eq!(target["write_source"], "proc/self/io", "{target}");
    assert!(target["write_bytes"].is_u64(), "{target}");
    assert!(target["write_reason"].is_null(), "{target}");
    let (times, _) = ask(&sample, &["times", "split.mix"]);
    let rows = times["cases"].as_array().expect("case histories");
    assert_eq!(rows.len(), 2, "{times}");
    for part in ["first", "second"] {
        let id = format!("split.mix-{part}::{part} runs");
        assert!(rows.iter().any(|row| row["case_id"] == id), "{times}");
    }
}

#[test]
fn a_parallel_part_keeps_its_pass_with_an_incomplete_tmpdir_sample() {
    let hides = r#"mkdir -m 000 "$TMPDIR/private""#;
    let (_sample, doc, exit) = at_once(["true", hides], &[], "");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    let parts = parts(&doc);
    assert!(parts[0]["tmpfs"].is_null(), "{doc}");
    assert_eq!(parts[1]["name"], "split.mix-second", "{doc}");
    assert_eq!(parts[1]["status"], "passed", "{doc}");
    assert!(parts[1]["tmpfs"].is_null(), "{doc}");
    assert!(doc["tmpfs"].is_null(), "{doc}");
}

#[test]
fn fail_fast_stops_a_started_sibling_and_opt_outs_keep_it_running() {
    let goes_on = "checks: { fail-fast: false }\n";
    for (args, settings) in [
        (&[] as &[&str], ""),
        (&["--no-fail-fast"], ""),
        (&[], goes_on),
    ] {
        let stops = args.is_empty() && settings.is_empty();
        // Nobody writes `release`, so the first failure must end this part.
        let awaited = if stops { "release" } else { "first.finished" };
        let peer = format!("until test -f {awaited}; do sleep .02; done\ntouch completed");
        let (sample, doc, exit) = at_once(["exit 1", &peer], args, settings);
        assert_eq!(exit, 1, "{doc}");
        let second = &parts(&doc)[1];
        let completed = sample.dir.path().join("completed").exists();
        if stops {
            assert_eq!(second["status"], "stopped", "{doc}");
            assert!(second["cases"].is_null(), "{doc}");
            let case = "split.mix-first::first runs";
            assert_eq!(doc["stopped"]["first_case"], case, "{doc}");
        } else {
            assert_eq!(second["status"], "passed", "{doc}");
            assert!(doc["stopped"].is_null(), "{doc}");
        }
        assert_eq!(completed, !stops, "{doc}");
    }
}

#[test]
fn a_red_part_leaves_the_later_ones_untouched() {
    let later = ["second", "third"].map(|name| (name, format!("touch {name}.ran")));
    let [second, third] = later
        .each_ref()
        .map(|(name, script)| (*name, script.as_str()));
    let sample = split(&[("first", "exit 1"), second, third], &[]);
    sample.machine("cpu=1");
    let (doc, exit) = ask(&sample, &["run", "split.mix"]);
    assert_eq!(exit, 1, "{doc}");
    let stop = &doc["stopped"];
    assert_eq!(stop["target"], "split.mix", "{doc}");
    assert_eq!(stop["first_case"], "split.mix-first::first runs", "{doc}");
    let untouched = json!(["split.mix-second", "split.mix-third"]);
    assert_eq!(stop["untouched_parts"], untouched, "{doc}");
    let parts = parts(&doc);
    assert_eq!(parts[1]["status"], "not_run", "{doc}");
    assert_eq!(parts[1]["reason"], "case_failure", "{doc}");
    assert!(parts[1]["cases"].is_null(), "{doc}");
    assert_eq!(doc["failures"][0]["log"], parts[0]["log"], "{doc}");
    assert!(!sample.dir.path().join("second.ran").exists());
}

#[test]
fn a_multi_target_filter_reconciles_misses_without_serial_dispatch() {
    let other = "paths: [other/**]\n\
                 custom: { other: { type: test, run: [touch, other.ran], reads: [] } }\n";
    let ran = [("first", "touch first.ran"), ("second", "touch second.ran")];
    let sample = split(&ran, &[("boundaries/api.yaml", other)]);
    sample.write("second/src/lib.rs", &TEST.replace("fn runs", "fn second"));
    let run = |filter: &str| {
        let args = ["run", "split.mix", "api.other", "--filter", filter];
        ask(&sample, &args)
    };
    let (doc, exit) = run("second");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["selected"], 1, "{doc}");
    assert_eq!(parts(&doc)[0]["status"], "filtered", "{doc}");
    assert_eq!(parts(&doc)[1]["status"], "passed", "{doc}");
    assert_eq!(doc["targets"][1]["status"], "no_tests", "{doc}");
    let ran = |name: &str| sample.dir.path().join(format!("{name}.ran")).exists();
    assert!(!ran("first") && ran("second") && !ran("other"), "{doc}");

    let (none, exit) = run("not-a-case");
    assert_eq!(exit, 2, "{none}");
    assert_eq!(none["cases"]["selected"], 0, "{none}");
}
