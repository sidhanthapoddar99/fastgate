use super::*;

#[test]
fn a_red_build_without_an_actionable_log_uses_the_diagnostic() {
    let mut printed = Printed {
        signal: None,
        run_document: None,
        stdout: String::new(),
        stderr: String::new(),
        exit: 1,
    };
    let mut doc = json!({
        "targets": [{
            "status": "failed",
            "log": "parts-status.log",
            "parts": [{"status": "failed"}]
        }],
        "diagnostics": [{
            "severity": "error",
            "code": "FG6024",
            "cause": "build failed",
            "next": "try the build again"
        }]
    });
    for (next, command) in [
        (json!("try the build again"), "try the build again"),
        (Value::Null, "fast-gate explain FG6024"),
    ] {
        doc["diagnostics"][0]["next"] = next;
        add(&mut printed, &mut doc, 0, None, 0, Mode::Json);
        assert_eq!(printed.exit, 1, "{doc}");
        assert_eq!(doc["verdict"]["state"], "red", "{doc}");
        assert!(doc["verdict"]["first_failure"].is_null(), "{doc}");
        assert_eq!(
            doc["next_action"],
            json!({"kind": "setup", "reason": "build failed", "command": command})
        );
    }
}
