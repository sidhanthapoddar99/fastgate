use super::*;
use crate::frame::emit;

#[test]
fn a_red_build_without_an_actionable_log_uses_the_diagnostic() {
    let mut printed = Printed::new(1, String::new(), String::new());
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
        (Value::Null, "fastgate explain FG6024"),
    ] {
        doc["diagnostics"][0]["next"] = next;
        add(&mut printed, &mut doc, 0, None, Mode::Json);
        assert_eq!(printed.exit, 1, "{doc}");
        assert_eq!(doc["verdict"]["state"], "red", "{doc}");
        assert!(doc["verdict"]["first_failure"].is_null(), "{doc}");
        assert_eq!(
            doc["next_action"],
            json!({"kind": "setup", "reason": "build failed", "command": command})
        );
    }
}

#[test]
fn only_a_refused_command_line_prints_a_verdict_line_here() {
    let refusal =
        Diagnostic::error(&code::USAGE, "`--jsn` is\nunknown").next("fastgate run --json");
    for (mode, expected) in [
        (
            Mode::Usage,
            "COULD NOT RUN `--jsn` is unknown · 0 passed · 0 failed · 0 not run · 0 no tests · 1.25 s\n\
             next: setup: fastgate run --json\n",
        ),
        (Mode::Agent, ""),
    ] {
        let mut printed = Printed::new(2, String::new(), String::new());
        let mut doc = emit::diagnostics_envelope("run", std::slice::from_ref(&refusal), 2);
        add(&mut printed, &mut doc, 1_250, None, mode);
        assert_eq!(printed.stdout, expected);
        assert_eq!(doc["verdict"]["state"], "could_not_run");
    }
}
