//! The question at the end of a run or a gate that shows a fault of fastgate itself, and its two
//! answers. The fault is a real crash, which only a test can ask for.

use super::{WHAT, draft, fake_gh, gh_calls, issue_created, read, running};
use crate::common::{Sample, code, conforms, git, stderr, stdout};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Output;

const LINE: &str = "ask the user once, yes or no: report to fastgate's GitHub that fastgate crashed \
                    (FG1900)? yes: fastgate report draft --fault internal-error, then fastgate \
                    report send <file> --yes · no: fastgate report decline internal-error";

/// A day and a second before the last question, in milliseconds.
const DAY_MS: u64 = 24 * 60 * 60 * 1000 + 1000;

/// A project whose home is there, as after its first run.
fn project() -> Sample {
    let s = running("['true']");
    let out = s.run(&["home", "init"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    s
}

/// `command` crashes in the folder `dir`, and may ask as it does for a user.
fn crash_in(s: &Sample, dir: &Path, command: &str, more: &[(&str, &str)]) -> Output {
    let asks = [("FG_TEST_PANIC_IN", command), ("FG_TEST_ASKS", "1")];
    let out = s.run_in(dir, &[command], &[&asks, more].concat());
    assert_eq!(code(&out), 70, "{}{}", stdout(&out), stderr(&out));
    out
}

/// The question at the end of a `command` that crashed.
fn question(s: &Sample, command: &str, more: &[(&str, &str)]) -> Option<String> {
    let text = stdout(&crash_in(s, s.dir.path(), command, more));
    let asked = text.matches("ask the user").count();
    let last = text.lines().last().filter(|_| asked > 0)?;
    assert!(asked == 1 && last.starts_with("ask the user"), "{text}");
    Some(last.to_owned())
}

fn record(s: &Sample) -> PathBuf {
    s.home.path().join("fastgate/reports/questions.json")
}

/// Changes what the home remembers of its questions.
fn remember(s: &Sample, change: impl FnOnce(&mut Value)) {
    let mut doc: Value = serde_json::from_str(&read(&record(s))).expect("the record reads");
    change(&mut doc);
    std::fs::write(record(s), doc.to_string()).expect("the record");
}

fn a_day_later(s: &Sample) {
    remember(s, |doc| {
        let asked = doc["asked_ms"].as_u64().expect("when it asked");
        doc["asked_ms"] = json!(asked - DAY_MS);
    });
}

fn after_an_update(s: &Sample) {
    remember(s, |doc| {
        doc["kinds"]["internal-error"]["version"] = json!("0.0.1")
    });
}

/// The title of a drafted report and its "What happened".
fn words(text: &str) -> (&str, &str) {
    let (title, rest) = text
        .split_once("\n\n## What happened\n\n")
        .expect("the head");
    let (happened, _) = rest.split_once("\n\n## ").expect("the next section");
    (title, happened)
}

#[test]
fn a_run_and_a_gate_that_crashed_end_with_one_question() {
    for command in ["run", "gate"] {
        let s = project();
        assert_eq!(
            question(&s, command, &[]).as_deref(),
            Some(LINE),
            "{command}"
        );
        assert_eq!(question(&s, command, &[]), None, "{command}: once");
    }
}

#[test]
fn a_question_comes_once_in_a_version_once_a_day_and_never_after_a_no() {
    let s = project();
    assert!(question(&s, "run", &[]).is_some());
    a_day_later(&s);
    assert_eq!(question(&s, "run", &[]), None, "the same version");
    after_an_update(&s);
    assert!(question(&s, "gate", &[]).is_some(), "a new version");
    after_an_update(&s);
    assert_eq!(question(&s, "gate", &[]), None, "the same day");

    let (doc, out) = s.json(&["report", "decline", "internal-error"]);
    assert_eq!(code(&out), 0, "{doc}");
    conforms(&s, &["report", "decline"], &doc);
    assert_eq!(
        (&doc["kind"], &doc["declined"]),
        (&json!("internal-error"), &json!(true))
    );
    a_day_later(&s);
    after_an_update(&s);
    assert_eq!(question(&s, "run", &[]), None, "the user said no");
}

#[test]
fn nobody_is_asked_in_ci_in_a_run_inside_another_or_when_the_setting_is_off() {
    let s = project();
    assert_eq!(question(&s, "run", &[("CI", "true")]), None, "CI");
    let inside = [(fastgate_base::env::LEASE_ENV, "1-1")];
    assert_eq!(question(&s, "gate", &inside), None, "inside another run");
    let out = s.run_env(&["run"], &[("FG_TEST_PANIC_IN", "run")]);
    assert!(!stdout(&out).contains("ask the user"), "a test of fastgate");

    let config = s.home.path().join("fastgate/fastgate.yaml");
    let before = read(&config);
    std::fs::write(&config, format!("{before}\nask-to-report: false\n")).expect("the setting");
    assert_eq!(question(&s, "run", &[]), None, "the setting");
    assert!(!record(&s).exists(), "nothing was asked");
    std::fs::write(&config, before).expect("the setting");
    assert!(question(&s, "run", &[]).is_some());
}

#[test]
fn the_json_report_of_a_crash_holds_the_question_and_its_commands() {
    for command in ["run", "gate"] {
        let s = project();
        let asks = [("FG_TEST_PANIC_IN", command), ("FG_TEST_ASKS", "1")];
        let (doc, out) = s.json_env(&[command], &asks);
        assert_eq!(code(&out), 70, "{doc}");
        conforms(&s, &[command], &doc);
        assert_eq!(doc["fault"]["kind"], "internal-error", "{doc}");
        let expected = json!({
            "question": "report to fastgate's GitHub that fastgate crashed (FG1900)?",
            "yes": [
                "fastgate report draft --fault internal-error",
                "fastgate report send <file> --yes",
            ],
            "no": "fastgate report decline internal-error",
        });
        assert_eq!(doc["fault"]["ask"], expected);
        let (doc, _) = s.json_env(&[command], &asks);
        conforms(&s, &[command], &doc);
        assert_eq!(doc["fault"]["ask"], Value::Null, "once");
    }
}

#[test]
fn a_draft_of_a_fault_needs_no_words_and_takes_more() {
    let s = project();
    let path = fake_gh(&s, true);
    let fault = ["report", "draft", "--fault", "internal-error"];
    let drafted = |more: &[&str]| {
        let (doc, out) = s.json_env(&[&fault, more].concat(), &[("PATH", &path)]);
        assert_eq!(code(&out), 0, "{doc}");
        conforms(&s, &["report", "draft"], &doc);
        read(Path::new(doc["path"].as_str().expect("the report's path")))
    };
    let text = drafted(&[]);
    let (title, happened) = words(&text);
    let own = "fastgate crashed (FG1900) or hit an internal error (FG1999) and kept no report";
    assert_eq!(title, format!("# {own}"));
    assert!(happened.starts_with(own), "{happened}");
    assert!(
        happened.ends_with("\n\nFault: internal-error"),
        "{happened}"
    );
    assert!(text.contains("- version: "), "{text}");

    let text = drafted(&["--title", "A crash at the start", "--what", WHAT]);
    let (title, happened) = words(&text);
    assert_eq!(title, "# A crash at the start");
    assert!(
        happened.starts_with(own) && happened.contains(WHAT),
        "{happened}"
    );
    assert!(!issue_created(&s), "{:?}", gh_calls(&s));

    for missing in [["--title", "t"], ["--what", "w"]] {
        let out = s.run(&[&["report", "draft"], missing.as_slice()].concat());
        assert_eq!(code(&out), 2, "without a fault both words are needed");
    }
}

/// The numbers of a fault come from the run's own report, so a run without it gives no draft.
#[test]
fn a_draft_takes_the_numbers_from_the_report_of_its_run() {
    let s = project();
    let path = fake_gh(&s, true);
    let env = [("PATH", path.as_str())];
    let (doc, out) = s.json_env(&["run"], &env);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["fault"], Value::Null, "a normal run has none: {doc}");
    let id = doc["short_id"].as_str().expect("the run's ID");
    let fault = ["report", "draft", "--fault", "waits-alone"];
    for args in [fault.to_vec(), [&fault, ["--run", id].as_slice()].concat()] {
        let out = s.run_env(&args, &env);
        let said = stderr(&out);
        assert_eq!(code(&out), 2, "{said}");
        assert!(said.contains("has no fault `waits-alone`"), "{said}");
    }

    let kept = PathBuf::from(doc["log"]["report"].as_str().expect("the kept report"));
    let mut report: Value = serde_json::from_str(&read(&kept)).expect("the report reads");
    let title = "A run waited 1m15s for memory while no other run was live";
    let happened = format!("{title}. At its last look it needed 6.4 GiB.");
    report["fault"] =
        json!({"kind": "waits-alone", "title": title, "happened": happened, "ask": null});
    std::fs::write(&kept, report.to_string()).expect("the kept report");
    let (doc, out) = s.json_env(&[&fault, ["--run", id].as_slice()].concat(), &env);
    assert_eq!(code(&out), 0, "{doc}");
    let text = read(Path::new(doc["path"].as_str().expect("the report's path")));
    let expected = format!("{happened}\n\nFault: waits-alone");
    assert_eq!(
        words(&text),
        (format!("# {title}").as_str(), expected.as_str())
    );
}

#[test]
fn a_sent_report_ends_the_question_for_its_kind_in_this_version() {
    let s = project();
    let path = fake_gh(&s, true);
    let env = [("PATH", path.as_str())];
    let (_, other) = draft(&s, &path, WHAT, &[]);
    let (doc, _) = s.json_env(&["report", "draft", "--fault", "internal-error"], &env);
    let file = doc["path"].as_str().expect("the report's path");
    let send = |file: &str| {
        let out = s.run_env(&["report", "send", file, "--yes"], &env);
        assert_eq!(code(&out), 0, "{}", stderr(&out));
    };
    send(other.to_str().expect("UTF-8"));
    assert!(!record(&s).exists(), "a report about something else");
    send(file);
    assert!(issue_created(&s));
    assert_eq!(question(&s, "run", &[]), None);
    after_an_update(&s);
    assert!(question(&s, "run", &[]).is_some(), "a new version");
}

/// The folder, the boundary and the check have names that tell whose project it is, and the message
/// of the crash holds the folder.
#[test]
fn no_name_of_the_project_is_in_the_question_the_title_or_the_text() {
    const TELLING: [&str; 3] = [
        "fgfixture-acme-shop",
        "fgfixture-payroll",
        "fgfixture-salaries",
    ];
    let s = project();
    let path = fake_gh(&s, true);
    let root = s.dir.path().join(TELLING[0]);
    std::fs::create_dir(&root).expect("the project's folder");
    let checks = format!(
        "paths: ['**']\ncustom:\n  {}: {{ type: test, run: ['false'], reads: [] }}\n",
        TELLING[2]
    );
    let file = format!("boundaries/{}.yaml", TELLING[1]);
    fastgate_workspace::config::test_project::write(&root, &[(&file, &checks)]);
    git(&root, &["init", "-q", "-b", "main"]);
    crate::common::commit(&root, "x");
    let red = s.run_in(&root, &["run"], &[]);
    assert_eq!(code(&red), 1, "{}", stdout(&red));

    let out = crash_in(&s, &root, "run", &[]);
    let text = stdout(&out);
    let all = format!("{text}{}", stderr(&out));
    assert!(all.contains(TELLING[0]), "the crash itself names it: {all}");
    let line = text.lines().last().expect("a line");
    assert_eq!(line, LINE);
    let args = ["report", "draft", "--fault", "internal-error"];
    let out = s.run_in(&root, &args, &[("PATH", &path)]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let said = stdout(&out);
    let file = said.strip_prefix("Wrote ").and_then(|t| t.split_once(" ("));
    let text = read(Path::new(file.expect("the report's path").0));
    let (title, happened) = words(&text);
    for name in TELLING {
        let clean = [line, title, happened]
            .iter()
            .all(|text| !text.contains(name));
        assert!(clean, "{name} in {line}\n{title}\n{happened}");
    }
}
