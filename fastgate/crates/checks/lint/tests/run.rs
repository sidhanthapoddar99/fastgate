//! Unit runs against stand-in tools, including repeat runs and launch failures.

use crate::common::{Project, codes, run_one};
use fastgate_diag::findings::{Status, UnitResult};
use fastgate_lint::inputs::receipt::{FileReceipt, FileReceipts};
use fastgate_lint::{Control, Ctx};
use fastgate_workspace::check::{Tool, Unit};
use std::collections::BTreeSet;
use std::time::Duration;

fn formatter() -> Project {
    Project::new(
        Tool::Oxfmt,
        &[
            ("app/.oxfmtrc.json", "{}"),
            ("app/src/a.ts", "const a = 1;\n"),
            ("app/src/b.ts", "ugly\n"),
        ],
    )
}

#[test]
fn a_formatter_checks_all_inputs_each_time() {
    let p = formatter();
    let unit = p.unit(Tool::Oxfmt, &["src"], &[]);
    let first = p.run(&unit);
    assert_eq!(first.status(), Status::Failed, "{:?}", first.problems());
    assert_eq!((first.files(), first.checked()), (2, 2));
    assert_eq!(first.findings()[0].file.as_deref(), Some("app/src/b.ts"));
    p.clear_calls();
    let second = p.run(&unit);
    assert_eq!((second.checked(), second.status()), (2, Status::Failed));
    assert_eq!(second.findings(), first.findings());
    assert!(p.calls().contains("src/a.ts") && p.calls().contains("src/b.ts"));
    p.clear_calls();
    std::fs::write(p.root().join("app/src/b.ts"), "const b = 2;\n").expect("edit");
    let edited = p.run(&unit);
    assert_eq!((edited.checked(), edited.status()), (2, Status::Passed));
    assert!(
        p.calls().contains("src/b.ts") && p.calls().contains("src/a.ts"),
        "{}",
        p.calls()
    );
}

#[test]
fn a_version_other_than_the_pin_is_not_run() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    let mut unit = p.unit(Tool::Ruff, &["pkg"], &[]);
    unit.version = "0.11.0".into();
    let r = p.run(&unit);
    assert_eq!((r.status(), codes(&r)), (Status::NotRun, vec!["FG9003"]));
    assert_eq!(p.calls(), "argv: --version\n", "only the version probe ran");
}

#[test]
fn a_missing_tool_is_not_run() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    std::fs::remove_file(p.root().join("app/fake.sh")).expect("remove");
    let r = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9002"], "the launch input is missing");
    assert!(p.calls().is_empty());
}

#[test]
fn version_pin_errors_never_retain_the_value_in_diagnostics_or_sarif() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    let mut unit = p.unit(Tool::Ruff, &["pkg"], &[]);
    for pin in [
        "secret value from config\nand another line",
        "1.1-secretPin",
    ] {
        unit.version = pin.into();
        let r = p.run(&unit);
        assert_eq!((r.status(), codes(&r)), (Status::NotRun, vec!["FG9003"]));
        assert!(!r.problems()[0].cause.contains(pin));
        assert!(
            !fastgate_diag::findings::sarif::log(&[r])
                .to_string()
                .contains("secret")
        );
    }
}

/// Ruff units over two folders of one project, the second named apart from the first.
fn two_ruff_units() -> (Project, Unit, Unit) {
    let p = Project::new(
        Tool::Ruff,
        &[("app/pkg/a.py", "x = 1\n"), ("app/lib/b.py", "y = 1\n")],
    );
    let first = p.unit(Tool::Ruff, &["pkg"], &[]);
    let mut second = p.unit(Tool::Ruff, &["lib"], &[]);
    second.name = "app-ruff-lib".into();
    (p, first, second)
}

/// Each unit in turn under one command's receipts, as `fastgate lint` runs them.
fn in_one_command(p: &Project, units: &[&Unit], receipts: &FileReceipts) -> Vec<UnitResult> {
    let ctx = Ctx {
        root: p.root(),
        project_files: &p.files,
        tracked_files: &p.files,
        threads: 1,
        limit: Duration::from_secs(30),
        control: Control {
            receipts: Some(receipts),
            ..Control::default()
        },
    };
    units.iter().map(|unit| run_one(unit, ctx, 1)).collect()
}

fn scanning(p: &Project) -> FileReceipts {
    let receipts = FileReceipts::default();
    receipts
        .start_scan(p.root(), 1, BTreeSet::new)
        .expect("a scan window");
    receipts
}

fn probes(p: &Project) -> usize {
    p.calls().matches("argv: --version\n").count()
}

#[test]
fn units_of_one_tool_in_one_command_ask_its_version_once() {
    let (p, first, second) = two_ruff_units();
    let receipts = scanning(&p);
    let results = in_one_command(&p, &[&first, &second], &receipts);
    for result in &results {
        assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
        assert_eq!(result.version.as_deref(), Some("0.17.6"));
    }
    assert_eq!(probes(&p), 1, "{}", p.calls());
    let receipt = receipts.finish().expect("the command's receipt");
    assert!(
        receipt.used_kept_version(),
        "the second unit leans on the window"
    );
}

/// The command's receipts refuse the second identity of the tool, and the new tool is asked
/// for its version rather than taking the old tool's answer.
#[test]
fn a_tool_replaced_between_units_is_asked_again_and_refused() {
    let (p, first, second) = two_ruff_units();
    let receipts = scanning(&p);
    let ran = in_one_command(&p, &[&first], &receipts);
    assert_eq!(ran[0].status(), Status::Passed, "{:?}", ran[0].problems());
    let fake = p.root().join("app/fake.sh");
    let script = std::fs::read_to_string(&fake).expect("fake");
    let newer = script.replace("echo \"ruff 0.17.6\"", "echo \"ruff 0.18.0\"");
    assert_ne!(newer, script);
    std::fs::remove_file(&fake).expect("remove");
    std::fs::write(&fake, newer).expect("replace");
    let refused = in_one_command(&p, &[&second], &receipts);
    assert_eq!(
        codes(&refused[0]),
        ["FG9013"],
        "{:?}",
        refused[0].problems()
    );
    assert_eq!(probes(&p), 2, "{}", p.calls());
}

#[test]
fn without_a_scan_window_each_unit_asks_its_tool() {
    let (p, first, second) = two_ruff_units();
    let receipts = FileReceipts::default();
    let results = in_one_command(&p, &[&first, &second], &receipts);
    assert!(results.iter().all(|r| r.status() == Status::Passed));
    assert_eq!(probes(&p), 2, "{}", p.calls());
    assert!(!receipts.finish().expect("receipt").used_kept_version());
}

#[test]
fn a_scan_window_answers_from_its_first_check_until_something_is_added() {
    let mut p = formatter();
    // A file's stamp can trail the coarse clock a window starts from by a tick.
    std::thread::sleep(Duration::from_millis(50));
    let receipts = scanning(&p);
    let held = |receipts: &FileReceipts| receipts.check(|all| all.verify_window().is_ok());
    assert!(held(&receipts).unwrap(), "nothing changed");
    p.put("app/src/a.ts", "const a = 2;\n");
    assert!(held(&receipts).unwrap(), "the answer of the first check");
    let now = receipts.check(|all| all.window_has_fifo().is_err());
    assert!(now.unwrap(), "a scan now sees the edit");
    let carried = FileReceipts::default();
    carried.add(receipts.finish().unwrap()).unwrap();
    assert!(
        held(&carried).unwrap(),
        "the answer travels with its window"
    );
    let bound = p.root().join("app/src/b.ts");
    let bound = FileReceipt::take([bound.to_str().unwrap()]).unwrap();
    carried.add(bound).unwrap();
    assert!(!held(&carried).unwrap(), "a receipt added after drops it");
}
