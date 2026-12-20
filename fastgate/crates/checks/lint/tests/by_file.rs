//! A formatter given files it skips: what each start costs, and that only the files it counted
//! are credited.

use crate::common::Project;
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
