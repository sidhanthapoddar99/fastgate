//! A formatter given files it skips: what each start costs, and that only the files it counted
//! are credited.

use crate::common::{Kept, Project};
use fastgate_diag::findings::Status;
use fastgate_workspace::check::Tool;
use std::collections::BTreeSet;

/// 48 files the stand-in formats, `.ts`, among 16 it skips as kinds it cannot format, `.png` and
/// `.py`, scattered so that every half of the list holds some of each.
fn scattered() -> Project {
    let mut p = Project::new(Tool::Oxfmt, &[("app/.oxfmtrc.json", "{}")]);
    for n in 0..16 {
        for file in ["a.ts", "b.ts", "c.ts"] {
            p.put(&format!("app/src/f{n:02}{file}"), "const a = 1;\n");
        }
        let skipped = if n % 2 == 0 { "d.png" } else { "d.py" };
        p.put(&format!("app/src/f{n:02}{skipped}"), "x\n");
    }
    p
}

/// The formatter's checks, not its version probe.
fn starts(p: &Project) -> usize {
    p.calls()
        .lines()
        .filter(|line| line.contains("--check"))
        .count()
}

/// The files of `p` the stand-in formats: every `.ts`, less those `skips` names.
fn formatted(p: &Project, skipped: impl Fn(&str) -> bool) -> BTreeSet<String> {
    let ts = p.files.iter().filter(|f| f.ends_with(".ts"));
    ts.filter(|f| !skipped(f)).cloned().collect()
}

#[test]
fn coloured_file_names_fail_inside_and_outside_the_batch() {
    let p = Project::new(
        Tool::Oxfmt,
        &[("app/zz-trial.js", ""), ("app/other.js", "")],
    );
    p.set("fake.sh", r#"
if [ "$1" = --version ]; then echo 'Version: 0.80.0'; exit 0; fi
printf 'Checking formatting...\n\n\033[38;2;244;191;117;1mzz-trial.js\033[0m (0ms)\n\n'
printf 'Format issues found in above 1 files. Run without `--check` to fix.\nFinished in 0ms on 1 files using 1 threads.\n'
exit 1
"#);
    for file in ["zz-trial.js", "other.js"] {
        let result = p.run(&p.unit(Tool::Oxfmt, &[file], &[]));
        assert_eq!(result.status(), Status::Failed, "{:?}", result.problems());
        assert_eq!(
            result.findings()[0].file.as_deref(),
            Some("app/zz-trial.js")
        );
        assert_eq!(result.checked(), usize::from(file == "zz-trial.js"));
    }
}

#[test]
fn skipped_kinds_cost_a_start_per_kind_not_per_file() {
    let p = scattered();
    let r = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert_eq!(r.status(), Status::Passed, "{:?}", r.problems());
    assert_eq!(r.covered_paths(), &formatted(&p, |_| false));
    // One call on the whole list, then one for each kind: `.png`, `.py` and `.ts`.
    assert_eq!(starts(&p), 4, "{}", p.calls());
}

#[test]
fn a_kind_the_formatter_takes_in_part_is_halved_until_each_file_is_known() {
    let p = scattered();
    p.set("skips", r"\.py$|\.png$|f03a\.ts$|f11c\.ts$");
    let r = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert_eq!(r.status(), Status::Passed, "{:?}", r.problems());
    let ignored = |f: &str| f.ends_with("f03a.ts") || f.ends_with("f11c.ts");
    assert_eq!(r.covered_paths(), &formatted(&p, ignored));
}

/// Every folder under the home that holds a formatter's skipped set, made or not yet filled.
fn hint_dirs(kept: &Kept) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![kept.dir.path().to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).expect("a folder").flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("oxfmt-skipped-") {
                found.push(path);
            } else {
                dirs.push(path);
            }
        }
    }
    found
}

/// The files the home keeps as the formatter's last skipped set.
fn hints(kept: &Kept) -> Vec<std::path::PathBuf> {
    let dirs = hint_dirs(kept);
    dirs.iter()
        .map(|dir| dir.join("skipped"))
        .filter(|f| f.exists())
        .collect()
}

#[test]
fn a_second_run_asks_about_the_files_skipped_before_in_one_call() {
    let p = scattered();
    let kept = Kept::new();
    let unit = p.unit(Tool::Oxfmt, &["src"], &[]);
    let first = p.run_kept(&unit, &kept);
    assert_eq!(first.covered_paths(), &formatted(&p, |_| false));
    p.clear_calls();
    let second = p.run_kept(&unit, &kept);
    assert_eq!(second.status(), Status::Passed, "{:?}", second.problems());
    assert_eq!(second.covered_paths(), first.covered_paths());
    // One call on the files it formatted before, one on those it skipped, which it skips again.
    assert_eq!(starts(&p), 2, "{}", p.calls());
}

#[test]
fn a_stale_hint_costs_starts_and_credits_only_what_the_tool_counted() {
    let p = scattered();
    let kept = Kept::new();
    let unit = p.unit(Tool::Oxfmt, &["src"], &[]);
    p.run_kept(&unit, &kept);
    // Now the stand-in formats the images it skipped, and skips a file it formatted.
    p.set("skips", r"\.py$|\.sh$|f03a\.ts$");
    let r = p.run_kept(&unit, &kept);
    assert_eq!(r.status(), Status::Passed, "{:?}", r.problems());
    let mut expected = formatted(&p, |f| f.ends_with("f03a.ts"));
    expected.extend(p.files.iter().filter(|f| f.ends_with(".png")).cloned());
    assert_eq!(r.covered_paths(), &expected);
    p.clear_calls();
    let again = p.run_kept(&unit, &kept);
    assert_eq!(again.covered_paths(), &expected);
    assert_eq!(starts(&p), 2, "the hint follows the tool: {}", p.calls());
}

#[test]
fn a_corrupt_hint_is_only_a_slower_run() {
    let p = scattered();
    let kept = Kept::new();
    let unit = p.unit(Tool::Oxfmt, &["src"], &[]);
    let first = p.run_kept(&unit, &kept);
    let hints = hints(&kept);
    assert_eq!(hints.len(), 1, "one hint for the unit");
    let mut garbage = b"\xff\xfe not a path\n../../etc/passwd\napp/src/f00a.ts\n".to_vec();
    garbage.extend(std::iter::repeat_n(b'x', 64));
    std::fs::write(&hints[0], garbage).expect("write");
    let r = p.run_kept(&unit, &kept);
    assert_eq!(r.status(), Status::Passed, "{:?}", r.problems());
    assert_eq!(r.covered_paths(), first.covered_paths());
}

#[test]
fn a_file_gone_from_the_project_leaves_the_hint_and_an_empty_hint_leaves_the_home() {
    let mut p = scattered();
    let kept = Kept::new();
    let unit = p.unit(Tool::Oxfmt, &["src"], &[]);
    p.run_kept(&unit, &kept);
    let gone = "app/src/f00d.png";
    std::fs::remove_file(p.root().join(gone)).expect("remove");
    p.files.retain(|f| f != gone);
    p.run_kept(&unit, &kept);
    let hint = std::fs::read_to_string(&hints(&kept)[0]).expect("the hint");
    assert!(!hint.lines().any(|line| line == gone), "{hint}");
    assert!(
        hint.lines().any(|line| line == "app/src/f02d.png"),
        "{hint}"
    );
    // Now the stand-in formats everything, so nothing is left to remember.
    p.set("skips", "^never$");
    p.run_kept(&unit, &kept);
    assert_eq!(hint_dirs(&kept), Vec::<std::path::PathBuf>::new());
}

#[test]
fn a_run_that_skips_nothing_keeps_nothing_in_the_home() {
    let p = Project::new(Tool::Oxfmt, &[("app/src/a.ts", "const a = 1;\n")]);
    let kept = Kept::new();
    let r = p.run_kept(&p.unit(Tool::Oxfmt, &["src"], &[]), &kept);
    assert_eq!(r.status(), Status::Passed, "{:?}", r.problems());
    assert_eq!(hint_dirs(&kept), Vec::<std::path::PathBuf>::new());
}

#[test]
fn another_checkout_of_the_project_uses_the_same_hint() {
    let first = scattered();
    let kept = Kept::new();
    first.run_kept(&first.unit(Tool::Oxfmt, &["src"], &[]), &kept);
    let second = scattered();
    let r = second.run_kept(&second.unit(Tool::Oxfmt, &["src"], &[]), &kept);
    assert_eq!(r.covered_paths(), &formatted(&second, |_| false));
    assert_eq!(starts(&second), 2, "{}", second.calls());
    assert_eq!(hint_dirs(&kept).len(), 1);
}
