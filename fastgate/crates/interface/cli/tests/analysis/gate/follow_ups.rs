use super::{APP, PASSES, Sample, app_with, code, fifo, fixture, gate, guard_off, word};
use crate::common::busy::{piped, until_beside};
use crate::common::kinds::kind;
use crate::common::{LIGHT_JOBS, commit, conforms, stdout};
use serde_json::Value;
use std::{fs, path::Path};

#[test]
fn a_failed_gate_shows_its_failure_as_run_does_and_last_knows_it() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let last = |args: &[&str]| {
        let words = [&["last"], args].concat();
        let (doc, out) = sample.json(&words);
        assert_eq!(code(&out), 0, "{doc:#}");
        conforms(&sample, &["last"], &doc);
        (doc, stdout(&sample.run(&words)))
    };
    let out = sample.run_env(&["run"], &[LIGHT_JOBS]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let (doc, text) = last(&[]);
    assert_eq!(doc["last"]["report"]["command"], "run", "{doc:#}");
    let said = stdout(&out);
    let progress = said.lines().next().expect("its first line");
    assert!(
        progress.starts_with("fastgate run: lint, types, tests and checks · 1 check with tests · "),
        "{said}"
    );
    for part in [
        "verdict: green · ",
        "types: passed (",
        "check app.tests passed · 1 cases",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(last(&["--failed"]).0["last"].is_null());

    let command = format!("{PASSES} || {{ echo wrong verdict; exit 1; }}");
    sample.write(APP, &app_with(&command));
    fs::write(sample.dir.path().join("verdict.txt"), "fail\n").unwrap();
    let out = sample.run_env(&["run"], &[LIGHT_JOBS]);
    let text = stdout(&out);
    assert_eq!(code(&out), 1, "{text}");
    let run = stdout(&sample.run_env(&["run", "--no-cache"], &[LIGHT_JOBS]));
    let block = |text: &str| {
        let lines = text.lines().skip_while(|line| !line.starts_with('✗'));
        let ends = |line: &&str| !line.starts_with("log: ") && !line.starts_with("check: ");
        lines
            .take_while(ends)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert!(
        block(&text)
            .iter()
            .any(|line| line.contains("wrong verdict")),
        "{text}"
    );
    assert_eq!(block(&text), block(&run), "{text}\n{run}");
    let log = text.lines().find_map(|line| line.strip_prefix("log: "));
    let log = fs::read_to_string(log.unwrap()).unwrap();
    assert!(log.contains("wrong verdict"), "{log}");
    let (doc, said) = last(&["--failed"]);
    assert_eq!(doc["last"]["report"]["command"], "run", "{doc:#}");
    sample.run_env(&["run", "--json"], &[LIGHT_JOBS]);
    let (doc, again) = last(&["--failed"]);
    assert_eq!(doc["last"]["report"]["command"], "run", "{doc:#}");
    assert!(again.contains("wrong verdict"), "{said}\n{again}");
}

#[test]
fn a_gate_that_ran_no_test_says_so_and_how_to_run_one() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let said = || {
        let out = sample.run_env(&["run", "--delta", "HEAD"], &[LIGHT_JOBS]);
        assert_eq!(code(&out), 0, "{}", stdout(&out));
        stdout(&out)
    };
    let text = said();
    let name = sample.dir.path().file_name().unwrap().to_str().unwrap();
    let place = format!(" · in {name} (main)\n");
    let verdict = |text: &str| {
        let line = text
            .lines()
            .find(|line| line.starts_with("fastgate run: green"));
        line.expect("its verdict").to_owned() + "\n"
    };
    let none = verdict(&text);
    let why = "fastgate run: green · 0 checks · nothing changed, so no test ran · ";
    assert!(none.starts_with(why) && none.ends_with(&place), "{text}");
    fs::write(sample.dir.path().join("verdict.txt"), "pass\n\n").unwrap();
    let text = said();
    let one = verdict(&text);
    assert!(
        one.contains(" · 1 case · ") && one.ends_with(&place),
        "{text}"
    );
}

#[test]
fn a_gate_with_no_commit_says_to_commit_first() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    crate::common::git(sample.dir.path(), &["update-ref", "-d", "HEAD"]);
    let (doc, out) = sample.json_env(&["run", "--delta", "HEAD"], &[LIGHT_JOBS]);
    assert_eq!(code(&out), 3, "{doc:#}");
    let said = &doc["diagnostics"][0];
    assert!(
        said["cause"].as_str().unwrap().contains("Commit first"),
        "{doc:#}"
    );
    assert_eq!(said["next"], "fastgate run");
    gate(&sample, &[], 0);
}

#[test]
fn gate_followup_admission_names_shared_external_build_and_target_directories() {
    if guard_off() {
        return;
    }
    let sample = Sample::on_disk();
    let outputs = tempfile::tempdir().unwrap();
    let build = outputs.path().join("build");
    let target = outputs.path().join("target");
    fs::create_dir(&build).unwrap();
    fs::create_dir(&target).unwrap();
    let folders =
        format!("env: {{ CARGO_BUILD_BUILD_DIR: {build:?}, CARGO_TARGET_DIR: {target:?} }}");
    let first = word("exec 3< .git/release; touch .git/first-ready; cat <&3");
    let second = word(r#"mkdir -p "$CARGO_BUILD_BUILD_DIR/second" "$CARGO_TARGET_DIR/second""#);
    let two = format!(
        "paths: ['**']
custom:
  first:
    type: test
    run: [/bin/sh, -ec, {first}]
    parallel: false
    {folders}
  second:
    type: test
    run: [/bin/sh, -ec, {second}]
    parallel: false
    {folders}
"
    );
    sample.config(&[("boundaries/two.yaml", &two)]);
    let home = "reserve:\n  disk-floor: 1KiB\n";
    crate::common::write(sample.home.path(), "fastgate/fastgate.yaml", home);
    sample.machine("cpu=1 memory=1GiB");
    let report = observe_second_output_refusal(&sample, &build);
    let test = &kind(&report, "tests");
    assert_eq!(
        kind(&report, "tests")["status"],
        "could_not_run",
        "{report}"
    );
    assert!(
        test["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                let cause = diagnostic["cause"].as_str().unwrap_or_default();
                cause.contains("disk space for ") && cause.contains(build.to_str().unwrap())
            }),
        "{report}"
    );
    assert!(!target.join("second").exists(), "{report}");
}

fn observe_second_output_refusal(sample: &Sample, build: &Path) -> Value {
    let git = sample.dir.path().join(".git");
    let release = git.join("release");
    fifo(&release);
    let barrier = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&release)
        .unwrap();
    let mut child = piped(sample.command().args(["run", "--json"]).envs([LIGHT_JOBS]));
    let ready = git.join("first-ready");
    until_beside(&mut child, "the first job ran", || ready.is_file());
    // Both jobs name this directory. The first job still holds the only test thread.
    fs::remove_dir(build).unwrap();
    std::os::unix::fs::symlink(build, build).unwrap();
    drop(barrier);
    let out = child.wait_with_output().unwrap();
    let doc = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 3, "{doc}");
    doc
}

#[test]
fn a_gate_leaves_its_suggestions_to_whoever_asks_for_them() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let noisy = "paths: [noise.txt]\ncustom:\n  \
                 cat: { type: test, run: [/bin/cat, noise.txt], reads: [] }\n";
    sample.write(".fastgate/boundaries/noisy.yaml", noisy);
    sample.write("noise.txt", &"output from the test\n".repeat(60_000));
    let doc = gate(&sample, &[], 0);
    assert!(doc.get("insights").is_none(), "{doc}");
    conforms(&sample, &["run"], &doc);
    let (found, _) = sample.json(&["improve"]);
    let mut keys = found["tracked"].as_array().unwrap().iter();
    let about = "FG6916:test:noisy.cat:";
    assert!(keys.any(|row| row["key"] == about), "{found}");
}

/// Each kind of check can give a warning, and the text has them all in one block over the verdict.
#[test]
fn a_gate_shows_each_open_warning_once_before_its_verdict() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    sample.write("outside/extra.rs", "");
    commit(sample.dir.path(), "a file of no boundary");
    let doc = gate(&sample, &[], 0);
    conforms(&sample, &["run"], &doc);
    let rows = doc["warnings"].as_array().expect("the open warnings");
    let row = rows.iter().find(|row| row["code"] == "FG2046");
    let id = row.unwrap_or_else(|| panic!("{doc}"))["id"]
        .as_str()
        .unwrap();

    let text = stdout(&sample.run_env(&["run"], &[LIGHT_JOBS]));
    let told = format!("warning FG2046  {id}  ");
    assert_eq!(text.matches(&told).count(), 1, "{text}");
    let (warning, verdict) = (text.find(&told), text.find("fastgate run: green"));
    assert!(warning < verdict, "{text}");
}
