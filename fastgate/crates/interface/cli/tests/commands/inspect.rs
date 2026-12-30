//! The public command over a configured project and its current files.

use super::schemas::{bundled, check, validator};
use crate::common::{Sample, code, commit, stdout};
use serde_json::Value;

const RULES: &str = ".fastgate/rules/layout.yaml";
const MANUAL: &str = "manual:
  why: Each tool needs a guide
  for-each: { file: 'tools/*/run' }
  needs: [./guide.md]
";

fn inspect(sample: &Sample, flags: &[&str], exit: i32) -> Value {
    let args = [&["inspect"][..], flags].concat();
    let (doc, output) = sample.json(&args);
    assert_eq!(code(&output), exit, "{args:?}: {doc}");
    check(&validator(&bundled("inspect.json")), &doc, "inspect");
    doc
}

#[test]
fn before_an_edit_the_command_only_needs_the_configuration() {
    let sample = Sample::command_without_repo();
    let text = stdout(&sample.run(&["inspect"]));
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.contains(".fastgate/rules/"), "{text}");
    assert_eq!(inspect(&sample, &[], 0)["summary"]["rules"], 0);
    sample.write(
        RULES,
        "layout:
  why: Keep scratch outside packages
  instead: Use the shared scratch folder
  folder: 'pkg/*/'
  holds-never: [tmp/]
  except:
    - { path: 'pkg/demo/tmp/', reason: Demonstration files }
",
    );
    let rules = inspect(&sample, &["--rules", "pkg/demo/tmp/proposed"], 0);
    let rule = &rules["rules"][0];
    assert_eq!(rule["name"], "layout");
    assert_eq!(rule["level"], "hint");
    assert_eq!(rule["exception"], "Demonstration files");
    assert_eq!(rule["why"], "Keep scratch outside packages");
    assert_eq!(rule["instead"], "Use the shared scratch folder");
    assert!(rules.get("findings").is_none());
    inspect(&sample, &["--rules", "../outside"], 2);
}

#[test]
fn a_rule_counts_committed_and_untracked_places_and_explains_what_it_missed() {
    let sample = Sample::new();
    let limits = "limits:
  why: Keep lint settings beside each manifest
  for-each: { file: 'apps/**/Cargo.toml' }
  needs: [./clippy.toml]
";
    let except = "  except:
    - { path: 'apps/**/vendor/**', reason: As published }
";
    sample.write("apps/x/crates/y/Cargo.toml", "");
    sample.write("apps/x/vendor/lib/Cargo.toml", "");
    sample.write(RULES, &format!("{limits}{except}"));
    commit(sample.dir.path(), "a nested crate without limits");
    sample.write("apps/x/Cargo.toml", "");
    sample.write("apps/x/clippy.toml", "");
    let doc = inspect(&sample, &[], 0);
    assert_eq!(doc["summary"]["places"], 2);
    assert_eq!(doc["counts"][0]["excepted"], 1);
    assert_eq!(doc["counts"][0]["broken"], 1);
    assert_eq!(doc["findings"][0]["level"], "hint");
    assert_eq!(
        doc["findings"][0]["at"]["file"],
        "apps/x/crates/y/Cargo.toml"
    );
    let text = stdout(&sample.run(&["inspect"]));
    assert!(
        text.contains("limits: 2 places, 1 broken, 1 excepted"),
        "{text}"
    );
    assert!(text.contains("apps/x/crates/y/clippy.toml"), "{text}");

    sample.write("apps/y/crates/a/Cargo.toml", "");
    sample.write("apps/y/crates/b/Cargo.toml", "");
    sample.write(RULES, &limits.replace("apps/**/", "apps/*/"));
    let narrow = inspect(&sample, &[], 0);
    assert_eq!(narrow["counts"][0]["places"], 1);
    assert_eq!(narrow["counts"][0]["missed"], 4);
    assert_eq!(narrow["counts"][0]["folders"][0], "apps/x/crates/y");
    let text = stdout(&sample.run(&["inspect"]));
    assert!(
        text.contains("not looked at: 4 other Cargo.toml, in apps/x/crates/y"),
        "{text}"
    );
    assert!(text.contains("and 1 more"), "{text}");
}

#[test]
fn a_rule_that_reaches_nothing_fails_even_at_hint_level() {
    let sample = Sample::new();
    sample.write(RULES, MANUAL);
    let doc = inspect(&sample, &["--limit", "30m"], 1);
    assert_eq!(doc["summary"]["places"], 0);
    assert_eq!(doc["counts"][0]["broken"], 1);
    assert_eq!(doc["findings"][0]["level"], "fail");
    assert_eq!(doc["diagnostics"][0]["code"], "FG1037");
    assert_eq!(
        doc["diagnostics"][0]["next"],
        "fastgate inspect --limit 30m --json"
    );
}

#[test]
fn an_unread_input_cannot_hide_a_known_failure_or_count_as_checked() {
    let sample = Sample::new();
    let guide = "guide:
  why: Each example has a guide
  for-each: { file: 'examples/*.json', value: id, reads: '<id>' }
  needs: [guides/<id>.md]
";
    sample.write(RULES, guide);
    sample.write("examples/one.json", "{");
    let gap = inspect(&sample, &[], 3);
    assert_eq!(gap["summary"]["places"], 0);
    assert_eq!(gap["unread"][0]["file"], "examples/one.json");
    assert_eq!(gap["unread"][0]["blocking"], true);
    assert_eq!(gap["diagnostics"][0]["code"], "FG1038");
    assert_eq!(gap["diagnostics"][0]["next"], "fastgate inspect --json");

    let layout =
        "layout: { why: Keep tools clean, level: fail, folder: tools/, holds-never: [tmp/] }\n";
    sample.write(RULES, &format!("{guide}{layout}"));
    sample.write("tools/tmp/log", "");
    let red = inspect(&sample, &[], 1);
    assert_eq!(red["summary"]["failed"], 1);
    assert_eq!(red["findings"][0]["rule"], "layout");
    assert_eq!(red["diagnostics"][0]["code"], "FG1037");
    assert_eq!(red["diagnostics"][1]["code"], "FG1038");
    assert_eq!(red["diagnostics"][1]["severity"], "warning");
}

#[test]
fn a_folder_link_is_named_but_neither_counted_nor_blocking() {
    let sample = Sample::new();
    sample.write(RULES, MANUAL);
    sample.write("tools/local/run", "");
    sample.write("tools/local/guide.md", "");
    sample.write("other/run", "");
    std::os::unix::fs::symlink("../other", sample.dir.path().join("tools/linked")).unwrap();
    let doc = inspect(&sample, &[], 0);
    assert_eq!(doc["summary"]["places"], 1);
    assert_eq!(doc["unread"][0]["file"], "tools/linked");
    assert_eq!(doc["unread"][0]["blocking"], false);
    let text = stdout(&sample.run(&["inspect"]));
    assert!(text.contains("tools/linked"), "{text}");
}
