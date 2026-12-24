use super::*;

/// What the worker of a lint against `HEAD` at `aaaa` printed, with exit 0.
fn printed(doc: &serde_json::Value, stderr: &str) -> Printed {
    Printed::new(0, doc.to_string(), stderr.into())
}

fn report() -> serde_json::Value {
    serde_json::json!({
        "command": "lint", "base_ref": "HEAD", "base": "aaaa", "exit_code": 0, "ok": true,
        "diagnostics": [],
    })
}

fn relayed(printed: Printed) -> Result<Printed, Failure> {
    relay(Kind::Lint, true, "HEAD", "aaaa", printed, &[])
}

#[test]
fn a_report_that_does_not_fit_names_each_field_with_both_values() {
    for (field, value, said) in [
        (
            "command",
            "typecheck".into(),
            r#"`command` is "typecheck", not "lint""#,
        ),
        (
            "base_ref",
            "main".into(),
            r#"`base_ref` is "main", not "HEAD""#,
        ),
        ("base", "bbbb".into(), r#"`base` is "bbbb", not "aaaa""#),
        ("exit_code", 1.into(), "`exit_code` is 1, not 0"),
        ("ok", serde_json::Value::Null, "`ok` is null, not true"),
    ] {
        let mut doc = report();
        doc[field] = value;
        let failure = relayed(printed(&doc, "")).expect_err(field);
        assert_eq!(
            failure.0[0].cause,
            format!("the lint worker's report does not fit the admitted check: {said}")
        );
    }
    let mut doc = report();
    doc["exit_code"] = 1.into();
    doc["ok"] = false.into();
    let failure = relayed(printed(&doc, "")).expect_err("two fields");
    assert!(
        failure.0[0]
            .cause
            .ends_with("`exit_code` is 1, not 0; `ok` is false, not true"),
        "{}",
        failure.0[0].cause
    );
}

#[test]
fn a_line_on_the_workers_stderr_is_passed_on_and_is_no_fault() {
    let said = "fastgate: could not sweep claimed temporary folder .claim-run-0: busy\n";
    let passed = relayed(printed(&report(), said)).expect("the report fits");
    assert_eq!((passed.exit, passed.stderr.as_str()), (0, said));
}

#[test]
fn a_fault_shows_the_first_lines_that_the_worker_wrote_to_stderr() {
    let long = "x".repeat(5_000);
    let said = format!("\nthread 'main' panicked at a.rs:1:2:\n{long}\n3\n4\n5\n6\nunseen\n");
    let failure = report::with_stderr(fault("no verdict"), &said);
    let notes = &failure.0[0].notes;
    assert_eq!(
        notes[0],
        "the worker's stderr: thread 'main' panicked at a.rs:1:2:"
    );
    assert!(
        notes[1].ends_with("x…") && notes[1].len() < 500,
        "{notes:?}"
    );
    assert_eq!(notes[5], "the worker's stderr: 6");
    assert_eq!(notes[6..], ["the worker's stderr was longer than this"]);
    let quiet = report::with_stderr(fault("no verdict"), "\n");
    assert!(quiet.0[0].notes.is_empty());
}
