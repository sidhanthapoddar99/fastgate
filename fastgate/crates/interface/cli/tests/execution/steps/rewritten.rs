//! A step that writes a file again each time it runs costs its targets their passes at most, and
//! never the run, however many targets need it.
use super::*;

/// `a` and `b` need the step `stage`, which has the config lines `says` and runs `script`. Git
/// ignores what `rules` names. The step also counts its runs in `.git/attempts`.
fn stage(says: &str, rules: &str, script: &str) -> Sample {
    let s = Sample::new();
    let mut text = format!(
        "[boundary.fixture]\npaths=['**']\n[step.stage]\ncommand=['sh','prepare']\n{says}\n"
    );
    for name in ["a", "b"] {
        text.push_str(&format!(
            "[target.{name}]\nboundary='fixture'\nneeds=['stage']\nrunner='command'\ncommand=['sh','check','{name}']\n"
        ));
    }
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    s.write(
        "prepare",
        &format!("set -e\necho run >> .git/attempts\n{script}\n"),
    );
    s.write("check", "echo run >> .git/ran-$1\ntest -f gen\n");
    s.write("seed", "good");
    s.write("gen", "good");
    s.write("sub/keep", "kept");
    s.write(".gitignore", rules);
    common::commit(s.dir.path(), "a step that writes a file again");
    s
}

/// How often the script that writes `.git/<log>` ran.
fn runs(s: &Sample, log: &str) -> usize {
    let text = std::fs::read_to_string(s.dir.path().join(".git").join(log));
    text.unwrap_or_default().lines().count()
}

/// Runs twice, which must pass. The targets reuse their passes the second time only when `kept`.
fn twice(s: &Sample, kept: bool, case: &str) -> Value {
    let run = || {
        let (doc, out) = s.json_env(
            &["run", "--cache", "--no-fail-fast"],
            &[common::FIXED_QUEUE],
        );
        assert_eq!(code(&out), 0, "{case}: {doc}");
        doc
    };
    run();
    let doc = run();
    for name in ["a", "b"] {
        let reused = !common::target(&doc, name)["reused"].is_null();
        assert_eq!(reused, kept, "{case}: {doc}");
        let starts = if kept { 1 } else { 2 };
        assert_eq!(runs(s, &format!("ran-{name}")), starts, "{case}: {doc}");
    }
    doc
}

const AGAIN: [(&str, &str); 3] = [
    ("gen", "cp seed gen"),
    ("gen", "cp seed .git/next; mv .git/next gen"),
    ("sub", "echo t > sub/t; cat sub/t; rm sub/t"),
];
const IGNORED: &str = "/gen\n/sub/\n";

/// Nobody can tell an edit and its undo from a step that writes what was there, so no pass rests on
/// such a file. The run says which file it was and what helps.
#[test]
fn a_step_that_writes_an_input_again_costs_the_pass_and_not_the_run() {
    for (path, script) in AGAIN {
        for (says, rules) in [
            ("", ""),
            ("inputs=['seed']", ""),
            ("inputs=['gen','sub/keep']", IGNORED),
        ] {
            let s = stage(says, rules, script);
            let case = format!("{says} {rules:?} {script}");
            let doc = twice(&s, false, &case);
            assert_eq!(runs(&s, "attempts"), 4, "{case}: {doc}");
            let cache = &common::target(&doc, "a")["cache"];
            let why = cache["why"].as_str().unwrap();
            assert!(
                why.contains(&format!("`{path}`")) && why.contains("`outputs`"),
                "{case}: {cache}"
            );
            assert_eq!(
                cache["preparation"]["outcome"], "retried",
                "{case}: {cache}"
            );
        }
    }
}

/// What such a file holds right after the step counts for the targets, so the pass stands, also when
/// the step says that it reads other files.
#[test]
fn an_ignored_file_that_no_step_names_keeps_the_pass_when_one_writes_it_again() {
    for says in ["", "inputs=['seed']"] {
        for (_, script) in &AGAIN[..2] {
            let s = stage(says, IGNORED, script);
            twice(&s, true, script);
        }
    }
}

/// The step may have read a file that came and went while it ran, and nobody can say what it held.
#[test]
fn a_file_that_came_and_went_in_an_ignored_folder_costs_the_pass() {
    let s = stage("", IGNORED, AGAIN[2].1);
    twice(&s, false, "transient");
}

#[test]
fn naming_what_a_step_writes_again_keeps_the_pass() {
    for (_, script) in AGAIN {
        let s = stage("outputs=['gen','sub']", "", script);
        twice(&s, true, script);
    }
}

/// An edit that lands while the steps run, each time they do, is an input that they may not have
/// seen. The targets run, and the next run starts them again.
#[test]
fn an_edit_during_both_attempts_stores_no_pass() {
    let s = stage(
        "",
        "",
        "cp gen \"$FASTGATE_RUN_DIR/copy\"; if test $(wc -l < .git/attempts) -le 2; then cat .git/attempts > gen; fi",
    );
    let doc = twice(&s, false, "edits");
    assert_eq!(runs(&s, "attempts"), 3, "{doc}");
    let why = common::target(&doc, "b")["cache"]["why"].to_string();
    assert!(why.contains("a verified pass was stored"), "{doc}");
}

/// The same with an ignored file that one step names while another step names nothing. The second
/// attempt reads `good`, and the file holds `bad` before the targets start.
#[test]
fn an_edit_to_a_named_ignored_input_stores_no_pass_beside_a_step_that_names_none() {
    let s = stage(
        "inputs=['seed']\n[step.other]\ncommand=['true']",
        "/seed\n/gen\n",
        "cp seed gen; cp gen seed; if test $(wc -l < .git/attempts) = 2; then echo bad > seed; fi",
    );
    configure(&s, &[("needs=['stage']", "needs=['stage','other']")]);
    s.write("check", "grep good gen\n");
    common::commit(s.dir.path(), "two steps");
    let run = |exit| {
        let args = ["run", "--cache", "--no-fail-fast"];
        let (doc, out) = s.json_env(&args, &[common::FIXED_QUEUE]);
        assert_eq!(code(&out), exit, "{doc}");
        doc
    };
    let first = run(0);
    let next = run(1);
    assert_eq!(next["cases"]["failed"], 2, "{next}");
    let told = first["diagnostics"].as_array().unwrap();
    let told = told.iter().filter(|d| d["code"] == "FG6046");
    assert_eq!(told.count(), 1, "{first}");
}

/// Targets that run one after another get the same advice.
#[test]
fn the_note_of_a_waiting_target_names_the_line_that_keeps_its_pass() {
    let s = stage("outputs=['made']", "/made\n", "cp seed gen; echo > made");
    let doc = twice(&s, false, "serial");
    let why = common::target(&doc, "b")["cache"]["why"].to_string();
    assert!(why.contains("`gen`") && why.contains("`outputs`"), "{doc}");
    let quiet = |d: &Value| d["code"] != "FG6046";
    assert!(
        doc["diagnostics"].as_array().unwrap().iter().all(quiet),
        "{doc}"
    );
}

/// The step names a listed file outside the boundary as what it reads and writes.
#[test]
fn a_file_outside_the_boundary_that_a_step_writes_again_keeps_the_pass() {
    let s = stage("inputs=['seed','gen']\noutputs=['gen']", "", "cp seed gen");
    configure(&s, &[("paths=['**']", "paths=['check']")]);
    twice(&s, true, "outside");
}

/// The step changes what it read, each time it runs. The run says so once, in its text too.
#[test]
fn a_result_that_may_not_fit_the_files_is_told_in_the_text() {
    for says in ["", "outputs=['made']"] {
        let s = stage(says, "/made\n", "echo again >> seed");
        let args = ["run", "--cache", "--no-fail-fast"];
        let out = s.command().envs([common::FIXED_QUEUE]).args(args).output();
        let out = out.unwrap();
        let text = format!("{}{}", common::stdout(&out), common::stderr(&out));
        assert_eq!(code(&out), 0, "{says}: {text}");
        assert_eq!(text.matches("warning[FG6046]: `seed`").count(), 1, "{text}");
    }
}
