//! The line at the end of a run or a gate that shows a fault of fastgate itself, and the two answers
//! to it. The fault is a real crash, which only a test can ask for.

use super::{WHAT, draft, fake_gh, gh_calls, issue_created, read, running};
use crate::common::{Sample, code, conforms, git, stderr, stdout};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Output;

const LINE: &str = "fastgate's own fault, not reported yet (seen for the first time): fastgate crashed \
                    (FG1900). You decide when to ask the user for a yes or no. yes: fastgate report \
                    draft --fault internal-error, then fastgate report send <file> --yes · no: \
                    fastgate report decline internal-error";

/// How each line of a fault begins.
const START: &str = "fastgate's own fault";

/// A project whose home is there, as after its first run.
fn project() -> Sample {
    let s = running("['true']");
    let out = s.run(&["home", "init"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    s
}

/// `command` crashes in the folder `dir`, and may tell of it as it does for a user.
fn crash_in(s: &Sample, dir: &Path, command: &str, more: &[(&str, &str)]) -> Output {
    let asks = [("FG_TEST_PANIC_IN", command), ("FG_TEST_ASKS", "1")];
    let out = s.run_in(dir, &[command], &[&asks, more].concat());
    assert_eq!(code(&out), 70, "{}{}", stdout(&out), stderr(&out));
    out
}

/// The line at the end of a `command` that crashed.
fn line(s: &Sample, command: &str, more: &[(&str, &str)]) -> Option<String> {
    let text = stdout(&crash_in(s, s.dir.path(), command, more));
    let told = text.matches(START).count();
    let last = text.lines().last().filter(|_| told > 0)?;
    assert!(told == 1 && last.starts_with(START), "{text}");
    Some(last.to_owned())
}

/// A file of what the home notes of its faults.
fn record(s: &Sample, name: &str) -> PathBuf {
    s.home.path().join(format!("fastgate/reports/{name}.json"))
}

const SEEN: &str = "faults-seen";
const REPORTED: &str = "fault-internal-error-reported";

/// Runs `report decline` with these words, and gives what it says stands now.
fn decline(s: &Sample, more: &[&str]) -> Value {
    let (doc, out) = s.json(&[&["report", "decline", "internal-error"], more].concat());
    assert_eq!(code(&out), 0, "{doc}");
    conforms(s, &["report", "decline"], &doc);
    assert_eq!(doc["kind"], "internal-error");
    doc["declined"].clone()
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
fn every_run_and_gate_that_crashes_ends_with_the_line_until_the_user_says_no() {
    let s = project();
    assert_eq!(line(&s, "run", &[]).as_deref(), Some(LINE));
    for (times, command) in [(2, "run"), (3, "gate"), (4, "gate")] {
        let again = line(&s, command, &[]).expect("each run has the line");
        let told = format!("{START}, not reported yet (seen {times} times since ");
        assert!(again.starts_with(&told), "{again}");
    }

    assert_eq!(decline(&s, &[]), json!(true));
    for command in ["run", "gate"] {
        assert_eq!(line(&s, command, &[]), None, "the user said no");
    }
    for _ in 0..2 {
        assert_eq!(decline(&s, &["--undo"]), json!(false));
    }
    let again = line(&s, "run", &[]).expect("the no is taken back");
    assert!(again.contains("(seen 7 times since "), "{again}");
}

#[test]
fn nobody_is_told_in_ci_in_a_run_inside_another_or_when_the_setting_is_off() {
    let s = project();
    assert_eq!(line(&s, "run", &[("CI", "true")]), None, "CI");
    let inside = [(fastgate_base::env::LEASE_ENV, "1-1")];
    assert_eq!(line(&s, "gate", &inside), None, "inside another run");
    let out = s.run_env(&["run"], &[("FG_TEST_PANIC_IN", "run")]);
    assert!(!stdout(&out).contains(START), "a test of fastgate");

    let config = s.home.path().join("fastgate/fastgate.yaml");
    let before = read(&config);
    std::fs::write(&config, format!("{before}\nask-to-report: false\n")).expect("the setting");
    assert_eq!(line(&s, "run", &[]), None, "the setting");
    assert!(!record(&s, SEEN).exists(), "nothing was told");
    std::fs::write(&config, before).expect("the setting");
    assert_eq!(line(&s, "run", &[]).as_deref(), Some(LINE));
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
        assert_eq!(doc["fault"]["note"]["state"], "open", "{doc}");
        assert_eq!(doc["fault"]["others"], json!([]), "{doc}");
        decline(&s, &[]);
        let (doc, _) = s.json_env(&[command], &asks);
        conforms(&s, &[command], &doc);
        assert_eq!(doc["fault"]["ask"], Value::Null, "the user said no");
        let note = &doc["fault"]["note"];
        assert_eq!(
            (&note["state"], &note["seen"]["times"]),
            (&json!("declined"), &json!(2))
        );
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
        happened.starts_with(own) && happened.contains(r"after I edited \<file>."),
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
    let waited = json!({"kind": "waits-alone", "title": title, "happened": happened, "note": null});
    report["fault"] = json!({
        "kind": "internal-error", "title": "fastgate crashed", "happened": "It crashed.",
        "note": null, "ask": null, "others": [waited],
    });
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
fn a_sent_report_is_named_by_its_issue_until_a_newer_version_shows_the_fault() {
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
    assert!(
        !record(&s, REPORTED).exists(),
        "a report about something else"
    );
    send(file);
    assert!(issue_created(&s));
    let kept: Value = serde_json::from_str(&read(&record(&s, REPORTED))).expect("it reads");
    let url = kept["url"].as_str().expect("the issue's URL");
    assert!(url.starts_with("https://github.com/"), "{url}");
    let told = line(&s, "run", &[]).expect("each run has the line");
    let start = format!("{START}: fastgate crashed (FG1900). It was reported on ");
    assert!(
        told.starts_with(&start) && told.ends_with(&format!(": {url}")),
        "{told}"
    );

    let older = json!({"at_ms": kept["at_ms"], "version": "0.0.1", "url": url});
    std::fs::write(record(&s, REPORTED), older.to_string()).expect("an older report");
    let told = line(&s, "run", &[]).expect("a newer version");
    let start = format!("{START}, reported for 0.0.1 on ");
    assert!(
        told.starts_with(&start) && told.contains(" still shows it: "),
        "{told}"
    );
    assert!(told.contains("--fault internal-error"), "{told}");
}

/// The folder, the boundary and the check have names that tell whose project it is, and the message
/// of the crash holds the folder.
#[test]
fn no_name_of_the_project_is_in_the_line_the_title_or_the_text() {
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
