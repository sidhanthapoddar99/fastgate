use super::*;

fn of(lines: &[&str]) -> Read {
    let lines: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
    read(&lines, Some("failed"), None)
}

const OUTPUT: &str = r#"assertion `left != right` failed: Output { status: ExitStatus(unix_wait_status(0)), stdout: "{\n  \"schema_version\": 1,\n  \"ok\": true\n}\n", stderr: "" }"#;

#[test]
fn two_short_values_are_the_gist_and_their_difference_is_found() {
    let read = of(&[
        "assertion `left == right` failed",
        "  left: [\"s\"]",
        " right: [\"s\", \"t\"]",
    ]);
    assert_eq!(read.kind, Kind::Assertion);
    assert_eq!(
        read.gist.as_deref(),
        Some(r#"left ["s"], right ["s", "t"]"#)
    );
    let sides = read.sides.as_ref().expect("two sides");
    assert_eq!(
        sides.values,
        [r#"["s"]"#.to_owned(), r#"["s", "t"]"#.to_owned()]
    );
    assert_eq!(sides.differs, Some(4));
    assert_eq!(read.message, ["assertion `left == right` failed"]);
    assert!(
        read.whole(),
        "the frame says nothing the gist and the sides do not"
    );
}

#[test]
fn the_words_of_an_assertion_are_its_gist() {
    let read = of(&[
        "assertion `left == right` failed: create returns 201",
        "  left: 409",
        " right: 201",
    ]);
    assert_eq!(read.gist.as_deref(), Some("create returns 201"));
    assert!(!read.folded);
    assert_eq!(read.sides.and_then(|s| s.differs), Some(0));
}

#[test]
fn a_long_printed_value_is_folded_in_the_gist_and_laid_out_in_the_message() {
    let read = of(&[OUTPUT, "  left: Some(0)", " right: Some(0)"]);
    assert_eq!(read.gist.as_deref(), Some("Output {…}"));
    assert!(read.folded);
    assert_eq!(read.sides.as_ref().and_then(|s| s.differs), None);
    let message = read.message.join("\n");
    let expected = r#"assertion `left != right` failed: Output {
  status: ExitStatus(unix_wait_status(0)),
  stdout:
    {
      "schema_version": 1,
      "ok": true
    },
  stderr: ""
}"#;
    assert_eq!(message, expected);
}

#[test]
fn a_json_document_is_folded_in_the_gist_and_pretty_in_the_message() {
    let doc =
        r#"{"schema_version":1,"command":"run","ok":true,"exit_code":0,"run_id":"1797757765804"}"#;
    let read = of(&[&format!("the committed contract names no change: {doc}")]);
    assert_eq!(read.kind, Kind::Failed);
    assert_eq!(
        read.gist.as_deref(),
        Some("the committed contract names no change: {…}")
    );
    assert_eq!(read.message[0], "the committed contract names no change: {");
    assert_eq!(read.message[1], r#"  "schema_version": 1,"#);
    assert_eq!(read.message.last().map(String::as_str), Some("}"));
}

#[test]
fn the_kind_comes_from_the_verdict_and_then_from_the_words() {
    let kind = |line: &str, status, why| read(&[line.to_owned()], status, why).kind;
    let unwrap = r#"called `Result::unwrap()` on an `Err` value: [Diagnostic { code: "FG2060" }]"#;
    assert_eq!(kind(unwrap, Some("failed"), None), Kind::Panic);
    assert_eq!(
        kind(
            "live::lifecycle exited exit status: 101",
            Some("failed"),
            None
        ),
        Kind::Exit(101)
    );
    assert_eq!(
        kind("assertion failed: x.is_empty()", Some("failed"), None),
        Kind::Assertion
    );
    assert_eq!(
        kind("assertion failed", Some("failed"), Some("timed_out")),
        Kind::TimedOut
    );
    assert_eq!(
        kind("uv was not found on PATH", Some("not_run"), None),
        Kind::NotRun
    );
    assert_eq!(
        kind("connection refused", Some("failed"), None),
        Kind::Failed
    );
    let jest = read(
        &["Expected: 3".to_owned(), "Received: 4".to_owned()],
        None,
        None,
    );
    assert_eq!(
        (jest.kind, jest.gist.as_deref()),
        (Kind::Assertion, Some("expected 3, received 4"))
    );
}

#[test]
fn short_words_stay_whole() {
    let read = of(&["connection refused (os error 111)"]);
    assert_eq!(
        read.gist.as_deref(),
        Some("connection refused (os error 111)")
    );
    assert!(read.whole());
    assert!(!of(&[OUTPUT]).whole());
    assert_eq!(of(&["", " "]).gist, None);
}

#[test]
fn the_path_of_the_log_is_no_part_of_the_gist() {
    for log in ["/home/dev/my logs/a.log", "~/a.log", r"C:\logs\a.log"] {
        let read = of(&[&format!("`tool` could not be executed; see {log}")]);
        assert_eq!(read.gist.as_deref(), Some("`tool` could not be executed"));
    }
    let advice = "the port is taken; see the README";
    assert_eq!(of(&[advice]).gist.as_deref(), Some(advice));
}

#[test]
fn brackets_that_do_not_close_are_prose() {
    let line = "1) the first step (of two failed";
    assert_eq!(of(&[line]).gist.as_deref(), Some(line));
    assert_eq!(lay(line), [line]);
}

#[test]
fn escapes_are_undone() {
    assert_eq!(
        lay::unescape(r#"a\n\"b\"\t\\ \u{e9}\u00e9 \q"#),
        "a\n\"b\"\t\\ éé \\q"
    );
}

/// A line cut as fastgate keeps it: its first 240 characters and the cut's mark.
fn cut(line: &str) -> String {
    let at = line
        .char_indices()
        .nth(240)
        .map_or(line.len(), |(at, _)| at);
    format!("{}…", &line[..at])
}

const LONG_OUTPUT: &str = r#"assertion `left != right` failed: Output { status: ExitStatus(unix_wait_status(0)), stdout: "{\n  \"schema_version\": 1,\n  \"command\": \"check\",\n  \"ok\": true,\n  \"exit_code\": 0,\n  \"summary\": {\n    \"file\": \"/tmp/.fastgate-1000/check/a1b2c3d4e5f6/summary.json\",\n    \"targets\": 14\n  }\n}\n", stderr: "" }"#;

#[test]
fn a_value_cut_where_its_line_was_kept_is_folded_and_laid_out_to_the_cut() {
    let kept = cut(LONG_OUTPUT);
    let read = of(&[&kept, "  left: Some(0)", " right: Some(0)"]);
    assert_eq!(read.kind, Kind::Assertion);
    assert_eq!(read.gist.as_deref(), Some("Output {…}"));
    assert!(read.folded, "the headline left most of the line out");
    let message = read.message.join("\n");
    assert!(!message.contains("\\n"), "escapes undone:\n{message}");
    assert!(message.contains("\"command\": \"check\","), "{message}");
    assert!(message.ends_with('…'), "the cut stays visible:\n{message}");
    assert!(read.message.len() > 4, "laid out:\n{message}");
}

#[test]
fn a_cut_line_with_no_value_open_at_the_cut_stays_as_it_was() {
    let read = of(&["the build stopped while it was loading…"]);
    assert_eq!(
        read.gist.as_deref(),
        Some("the build stopped while it was loading…")
    );
    assert!(!read.folded);
}

#[test]
fn two_values_cut_alike_are_never_called_equal() {
    let alike = of(&["assertion failed", "  left: \"abcdef…", " right: \"abcdef…"]);
    let sides = alike.sides.expect("two sides");
    assert_eq!(sides.differs, None);
    assert!(sides.cut, "what was cut may still differ");
    let longer = of(&["assertion failed", "  left: abcdefgh", " right: abc…"]);
    let sides = longer.sides.expect("two sides");
    assert_eq!(
        sides.differs, None,
        "the cut one may go on as the other does"
    );
    let shorter = of(&["assertion failed", "  left: ab", " right: abc…"]);
    assert_eq!(shorter.sides.and_then(|s| s.differs), Some(2));
    let whole = of(&["assertion failed", "  left: 1", " right: 1"]);
    assert!(!whole.sides.expect("two sides").cut);
}

#[test]
fn deeply_nested_values_are_read_in_one_pass() {
    for depth in [25, 5_000] {
        let deep = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
        let read = of(&[&format!("expected {deep}")]);
        assert_eq!(read.gist.as_deref(), Some("expected […]"), "depth {depth}");
        assert!(!read.message.is_empty());
        let open = format!("expected {}1, 2…", "[".repeat(depth));
        assert_eq!(of(&[&open]).gist.as_deref(), Some("expected […]"));
    }
}

#[test]
fn the_gist_of_a_target_that_a_step_blocked_is_the_step() {
    let gist = |text: &str| read(&[text.to_owned()], Some("not_run"), None).gist;
    let failed = "target `api` did not run: recipe `gen` failed";
    let log = "; see /h/logs/step.gen.log";
    assert_eq!(
        gist(&format!("{failed}{log}")).as_deref(),
        Some("`gen` failed")
    );
    let why = format!("{failed}: it ran past its limit{log}");
    assert_eq!(
        gist(&why).as_deref(),
        Some("`gen` failed: it ran past its limit")
    );
}
