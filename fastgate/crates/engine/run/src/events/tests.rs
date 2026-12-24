use super::*;
use crate::Reported::{self, Failed, Passed, Skipped};
use std::io::Write;

pub(super) mod samples;

const START: &str = r#"{"t":"start","v":1,"tool":"x","version":"9","root":"/r"}"#;
const PASSED: &str =
    r#"{"t":"case","file":"a","name":"one","outcome":"passed","ms":2.5,"attempts":1}"#;

/// A finished stream of these lines, with an `end` that counts them right.
fn whole(lines: &[&str], left: u64) -> String {
    let end = format!(r#"{{"t":"end","lines":{},"left":{left}}}"#, lines.len());
    lines
        .iter()
        .chain([&end.as_str()])
        .map(|line| format!("{line}\n"))
        .collect()
}

fn read_text(text: &str) -> (Vec<Event>, Result<End, Fault>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events");
    std::fs::write(&path, text).unwrap();
    read(&path)
}

#[track_caller]
fn bad(text: &str, why: &str) {
    match read_text(text).1 {
        Err(Fault::Bad(said)) => assert!(said.contains(why), "{said}"),
        other => panic!("{other:?} for {text}"),
    }
}

/// Each result's ID, what it reported, and its retries when the tool proved them.
pub(in crate::events) fn results(events: &[Event]) -> Vec<(String, Reported, Option<usize>)> {
    let cases = events.iter().filter_map(|event| match event {
        Event::Case(case) => Some(case.clone().result()),
        _ => None,
    });
    cases.map(|it| (it.id.0, it.reported, it.retries)).collect()
}

#[test]
fn a_whole_stream_is_evidence_and_says_more_than_this_reader_knows() {
    let more = r#"{"t":"file","file":"a","ms":9,"finished":true,"new":[1]}"#;
    let (events, end) = read_text(&whole(&[START, PASSED, more], 0));
    assert_eq!(events.len(), 4);
    assert_eq!(end.unwrap().left, 0);
    assert_eq!(results(&events), [("a one".to_owned(), Passed, Some(0))]);
}

#[test]
fn a_stream_without_its_end_is_a_fault() {
    for lines in [vec![], vec![START], vec![START, PASSED]] {
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        assert_eq!(read_text(&text).1, Err(Fault::NoEnd));
    }
    let nowhere = Path::new("/nothing/is/here");
    assert_eq!(read(nowhere).1, Err(Fault::NoEnd));
}

#[test]
fn a_stream_that_breaks_a_rule_is_a_fault() {
    let end = |lines: u64| format!(r#"{{"t":"end","lines":{lines},"left":0}}"#);
    let text = whole(&[START, PASSED], 0);
    bad(
        &format!("{START}\n{PASSED}\n{}\n", end(3)),
        "has 2 lines and says 3",
    );
    bad(
        &format!("{START}\n{PASSED}\n{}\n", end(1)),
        "has 2 lines and says 1",
    );
    bad(&text[..text.len() - 1], "cut off");
    bad(&format!("{text}{PASSED}\n"), "after the end");
    bad(&whole(&[START, START], 0), "second start");
    bad(&whole(&[PASSED], 0), "not a start");
    bad(
        &whole(&[&START.replace("\"v\":1", "\"v\":2"), PASSED], 0),
        "unknown version 2",
    );
    bad(&whole(&[START, r#"{"t":"other"}"#], 0), "line 2");
    bad(&whole(&[START, &PASSED[..40], PASSED], 0), "line 2");
    bad(&whole(&[START, &format!("{PASSED}{PASSED}")], 0), "line 2");
    bad(&whole(&[START, PASSED, PASSED], 0), "a one ended twice");
    bad(
        &whole(&[START, &PASSED.replace("passed", "odd")], 0),
        "line 2",
    );
    bad(
        &whole(
            &[START, &PASSED.replace("\"attempts\":1", "\"attempts\":0")],
            0,
        ),
        "attempts",
    );
    let begin = r#"{"t":"begin","file":"a","name":"two"}"#;
    bad(&whole(&[START, begin, PASSED], 0), "a two never ended");
}

#[test]
fn an_error_that_the_tool_reports_is_a_fault() {
    let fault = r#"{"t":"fault","message":"it broke"}"#;
    let (_, end) = read_text(&whole(&[START, PASSED, fault], 0));
    assert_eq!(end, Err(Fault::Tool(vec!["it broke".to_owned()])));
}

#[test]
fn work_left_over_is_a_fault_unless_a_case_failed() {
    let (_, end) = read_text(&whole(&[START, PASSED], 3));
    assert!(matches!(end, Err(Fault::Tool(why)) if why[0].contains("3 planned")));
    // A test that ends the tool is the one that never ended.
    let begin = r#"{"t":"begin","file":"a","name":"two"}"#;
    let (_, end) = read_text(&whole(&[START, PASSED, begin], 1));
    assert!(matches!(end, Err(Fault::Tool(why)) if why[0].contains("early, in a two: 1")));
    let failed = PASSED.replace("passed", "failed");
    assert_eq!(read_text(&whole(&[START, &failed], 3)).1.unwrap().left, 3);
}

#[test]
fn a_running_tool_is_followed_line_by_line() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events");
    let (mut events, mut seen) = (Events::follow(&path), Vec::new());
    events.more(&mut |event| seen.push(event)).unwrap();
    assert!(seen.is_empty(), "the file is not there yet");
    let mut file = File::create(&path).unwrap();
    let begin = r#"{"t":"begin","file":"a","name":"one"}"#;
    write!(file, "{START}\n{begin}\n{}", &PASSED[..20]).unwrap();
    events.more(&mut |event| seen.push(event)).unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        events.running().map(|key| key.id().0).collect::<Vec<_>>(),
        ["a one"]
    );
    writeln!(file, "{}", &PASSED[20..]).unwrap();
    events.more(&mut |event| seen.push(event)).unwrap();
    assert_eq!((seen.len(), events.running().count()), (3, 0));
    writeln!(file, r#"{{"t":"end","lines":3,"left":0}}"#).unwrap();
    assert!(events.finish(&mut |_| ()).is_ok());
}

#[test]
fn a_file_that_shrinks_is_a_fault() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events");
    std::fs::write(&path, format!("{START}\n{PASSED}\n")).unwrap();
    let mut events = Events::follow(&path);
    events.more(&mut |_| ()).unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(3)
        .unwrap();
    let end = events.finish(&mut |_| ());
    assert!(matches!(end, Err(Fault::Bad(why)) if why.contains("shrank")));
}

#[test]
fn a_fault_stays_however_the_file_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events");
    std::fs::write(&path, format!("{START}\nnot a line\n")).unwrap();
    let mut events = Events::follow(&path);
    let first = events.more(&mut |_| ()).unwrap_err();
    let mut file = File::options().append(true).open(&path).unwrap();
    write!(file, "{PASSED}\n{{\"t\":\"end\",\"lines\":3,\"left\":0}}\n").unwrap();
    assert_eq!(events.finish(&mut |_| ()), Err(first));
}

#[test]
fn an_outcome_becomes_what_fastgate_reports() {
    let case = |outcome: &str, rest: &str| {
        let line = format!(r#"{{"t":"case","file":"a b","outcome":"{outcome}"{rest}}}"#);
        match serde_json::from_str(&line).unwrap() {
            Event::Case(case) => case.result(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(case("passed", "").reported, Passed);
    assert_eq!(case("xpassed", "").reported, Passed);
    assert_eq!(case("skipped", "").reported, Skipped);
    assert_eq!(case("xfailed", "").reported, Skipped);
    let failed = case(
        "failed",
        r#","ms":1500,"attempts":3,"message":"m","output":"o","dropped":7"#,
    );
    assert_eq!((failed.id.0.as_str(), failed.reported), ("a b", Failed));
    assert_eq!((failed.retries, failed.earlier.len()), (Some(2), 2));
    assert_eq!(
        failed.duration,
        Some(std::time::Duration::from_millis(1500))
    );
    assert_eq!(
        (failed.output.as_str(), failed.output_bytes_dropped),
        ("o", 7)
    );
    // Without a count the pass cannot be used again.
    let unknown = case("passed", "");
    assert!(unknown.retries.is_none() && unknown.retry_count_unknown);
    let key = CaseKey {
        file: "a.ts".to_owned(),
        project: Some("web".to_owned()),
        name: Some("b".to_owned()),
    };
    assert_eq!(key.id().0, "a.ts |web| b");
}
