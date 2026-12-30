//! The gate checks current paths even when its other checks reuse a pass.

use super::{commit, conforms, fixture, gate, guard_off};
use crate::common::{LIGHT_JOBS, code, stdout};

const RULES: &str = ".fastgate/rules/layout.yaml";

#[test]
fn the_gate_checks_committed_files_again_on_a_stored_pass() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    assert!(gate(&sample, &["--all"], 0).get("inspect").is_none());
    let layout = "layout:
  why: Keep scratch outside packages
  level: fail
  folder: 'app/*/'
  holds-never: [tmp/]
";
    sample.write(RULES, layout);
    sample.write("app/pkg/tmp/work", "");
    commit(sample.dir.path(), "existing package layout");
    let red = gate(&sample, &["--all"], 1);
    conforms(&sample, &["gate"], &red);
    let report = &red["inspect"];
    assert_eq!(report["summary"]["failed"], 1);
    assert_eq!(report["counts"][0]["rule"], "layout");
    assert_eq!(red["diagnostics"][0]["code"], "FG1037");
    let repeated = sample.run_env(&["gate", "--all"], &[LIGHT_JOBS]);
    let text = stdout(&repeated);
    assert_eq!(code(&repeated), 1, "{text}");
    let line = "rules: 1 rule, 1 place, 1 broken · fastgate inspect";
    assert_eq!(text.matches(line).count(), 1, "{text}");
    assert!(!text.contains("Keep scratch outside packages"), "{text}");
    assert!(gate(&sample, &["--test-all"], 0).get("inspect").is_none());

    sample.write(RULES, &layout.replace("level: fail", "level: hint"));
    let hint = gate(&sample, &["--all"], 0);
    assert_eq!(hint["inspect"]["findings"][0]["level"], "hint");
    assert!(hint["inspect"]["line"].as_str().unwrap().contains("1 hint"));
}

#[test]
fn the_gate_distinguishes_an_empty_pattern_from_an_unreadable_match() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    sample.write(
        RULES,
        "guide:
  why: Document every example
  for-each: { file: 'app/examples/*.json', value: id, reads: '<id>' }
  needs: [app/guides/<id>.md]
",
    );
    let empty = gate(&sample, &["--all"], 1);
    assert_eq!(empty["diagnostics"][0]["code"], "FG1037");
    let line = empty["inspect"]["line"].as_str().unwrap();
    assert!(line.contains("0 places, 1 broken"), "{line}");

    sample.write("app/examples/one.json", "{");
    let gap = gate(&sample, &["--all"], 3);
    let report = &gap["inspect"];
    conforms(&sample, &["inspect"], report);
    assert_eq!(gap["diagnostics"][0]["code"], "FG1038");
    assert_eq!(report["unread"][0]["file"], "app/examples/one.json");
    let line = report["line"].as_str().unwrap();
    assert!(line.contains("0 places, 0 broken, 1 not checked"), "{line}");
}
