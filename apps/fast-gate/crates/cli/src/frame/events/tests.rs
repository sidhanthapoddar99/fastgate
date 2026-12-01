use super::*;

/// A run document that says green, as a worker that saw every target pass writes it.
fn says_green() -> Value {
    json!({
        "schema_version": 1, "command": "run", "ok": true, "exit_code": 0,
        "targets": [], "cases": {"selected": 0}, "failures": [], "diagnostics": [],
    })
}

/// A run in `mode` whose document says green but whose process returns 3: the report the log
/// keeps, and the printed document, say what the process returns.
#[test]
fn the_settled_report_never_says_green_for_a_run_that_was_not() {
    for mode in [
        Mode::Json,
        Mode::Agent,
        Mode::Headless,
        Mode::Text,
        Mode::Live,
    ] {
        let dir = tempfile::tempdir().expect("a log folder");
        let log = dir.path().join("run.log");
        let stream = Stream::start(mode, 30);
        stream.live.plan(Plan {
            targets: Vec::new(),
            header: "nothing".into(),
            log: Some(Ok(LogPlace::named(&log))),
            theme: None,
        });
        let json = mode.json();
        let printed = stream.finish(Printed {
            run_document: (!json).then(says_green),
            stdout: if json {
                says_green().to_string()
            } else {
                String::new()
            },
            stderr: String::new(),
            exit: 3,
        });
        assert_eq!(printed.exit, 3, "{mode:?}");
        let report = std::fs::read(dir.path().join("run.report.json")).expect("the report");
        let report: Value = serde_json::from_slice(&report).expect("JSON");
        let said = |doc: &Value| (doc["ok"].clone(), doc["exit_code"].clone());
        assert_eq!(
            said(&report),
            (json!(false), json!(3)),
            "{mode:?}: {report}"
        );
        if json {
            let doc: Value = serde_json::from_str(&printed.stdout).expect("a JSON document");
            assert_eq!(said(&doc), (json!(false), json!(3)), "{mode:?}: {doc}");
        }
    }
}
