//! What the reporters say about the sample files, in a recorded stream or a live one.

use super::*;

/// What pytest reports for the sample files, read from a recorded stream or a live one.
#[track_caller]
pub(in crate::events) fn pytest_sample(events: &[Event]) {
    let cases = [
        ("test_ok", Passed),
        ("test_prints_a_forged_line", Passed),
        ("test_fails", Failed),
        ("test_skip", Skipped),
        ("test_xfail", Skipped),
        ("test_xpass", Passed),
        ("test_odd[a::b]", Passed),
        ("test_odd[new\\nline]", Passed),
        ("test_odd[]]", Passed),
        ("test_odd[\\U0001f600]", Passed),
        ("test_odd[\\ud800]", Passed),
        ("test_odd[ x y ]", Passed),
        ("TestClass::test_teardown", Failed),
        ("test_sees_nothing_of_fastgate", Passed),
        ("test_spawns", Passed),
        ("test_forks", Passed),
    ];
    let cases =
        cases.map(|(name, reported)| (format!("tests/test_cases.py {name}"), reported, Some(0)));
    let mut expected = vec![("tests/test_lost.py".to_owned(), Failed, Some(0))];
    expected.extend(cases);
    assert_eq!(results(events), expected);
    let output = events.iter().find_map(|event| match event {
        Event::Case(case) if case.key.name.as_deref() == Some("test_fails") => Some(case),
        _ => None,
    });
    let failed = output.unwrap();
    assert_eq!(failed.message.as_deref(), Some("assert 1 == 2"));
    assert!(failed.output.contains("told é"), "{}", failed.output);
    fixtures_files_and_modules(events);
}

#[track_caller]
fn fixtures_files_and_modules(events: &[Event]) {
    let database = |event: &&Event| matches!(event, Event::Fixture { name, file, .. } if name == "database" && file.as_deref() == Some("tests/test_cases.py"));
    assert_eq!(events.iter().filter(database).count(), 1);
    let files: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::File(file) => Some((file.file.as_str(), file.finished, file.fixtures.len())),
            _ => None,
        })
        .collect();
    assert_eq!(
        files,
        [
            ("tests/test_lost.py", true, 0),
            ("tests/test_cases.py", true, 1)
        ]
    );
    assert_eq!(loaded(events), ["tests/conftest.py", "tests/test_cases.py"]);
}

/// Every module that the stream names, for any file.
pub(in crate::events) fn loaded(events: &[Event]) -> Vec<&str> {
    let paths = events.iter().filter_map(|event| match event {
        Event::Modules { paths, .. } => Some(paths),
        _ => None,
    });
    let paths: BTreeSet<&str> = paths.flatten().map(String::as_str).collect();
    paths.into_iter().collect()
}

/// The results that Vitest and Jest share for their sample files.
#[track_caller]
pub(in crate::events) fn script_sample(events: &[Event], own: &[(&str, Reported, Option<usize>)]) {
    let shared = [
        ("cases.test.js ok", Passed, Some(0)),
        ("cases.test.js same", Passed, Some(0)),
        ("cases.test.js same#2", Passed, Some(0)),
        ("cases.test.js odd a > b", Passed, Some(0)),
        ("cases.test.js odd new\nline", Passed, Some(0)),
        ("cases.test.js odd ]", Passed, Some(0)),
        ("cases.test.js odd \u{1f600}", Passed, Some(0)),
        ("cases.test.js odd \\ud800", Passed, Some(0)),
        ("cases.test.js sees nothing of fastgate", Passed, Some(0)),
        ("cases.test.js fails", Failed, Some(0)),
        ("cases.test.js skipped", Skipped, Some(0)),
        ("cases.test.js later", Skipped, Some(0)),
        ("cases.test.js known", Passed, Some(0)),
        ("lost.test.js", Failed, Some(0)),
    ];
    let mut expected: Vec<_> = shared
        .iter()
        .chain(own)
        .map(|(id, reported, retries)| ((*id).to_owned(), *reported, *retries))
        .collect();
    let mut found = results(events);
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    found.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(found, expected);
    let failed = events.iter().find_map(|event| match event {
        Event::Case(case) if case.key.name.as_deref() == Some("fails") => {
            Some(case.output.as_str())
        }
        _ => None,
    });
    assert!(failed.unwrap().contains("told "), "{failed:?}");
}

pub(in crate::events) const VITEST: [(&str, Reported, Option<usize>); 4] = [
    ("cases.test.js flaky", Passed, Some(1)),
    ("cases.test.js repeats", Passed, Some(0)),
    ("cases.test.js hook > never", Skipped, Some(0)),
    ("cases.test.js", Failed, Some(0)),
];
pub(in crate::events) const JEST: [(&str, Reported, Option<usize>); 4] = [
    ("cases.test.js prints a forged line", Passed, Some(0)),
    ("cases.test.js hook > never", Failed, Some(0)),
    ("retry.test.js flaky", Passed, Some(1)),
    ("retry.test.js clean", Passed, Some(0)),
];

#[test]
fn recorded_streams_of_each_tool_are_read() {
    let sample = |text: &str| {
        let (events, end) = read_text(text);
        assert_eq!(end.map(|end| end.left), Ok(0));
        events
    };
    pytest_sample(&sample(include_str!("../samples/pytest.jsonl")));
    let vitest = sample(include_str!("../samples/vitest.jsonl"));
    script_sample(&vitest, &VITEST);
    assert_eq!(loaded(&vitest), ["cases.test.js", "dep.js", "lost.test.js"]);
    script_sample(&sample(include_str!("../samples/jest.jsonl")), &JEST);
}
