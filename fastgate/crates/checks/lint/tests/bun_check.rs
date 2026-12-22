//! `bun check` as a type checker: every call names a state file of its own, a pass needs Bun's
//! summary to prove it covered the program, the pass key holds the checker, its version and
//! whether it ran with state, and a cold failure deletes the kept state.

use crate::common::{Kept, Project, codes};
use fastgate_diag::findings::result::Status;
use fastgate_workspace::check::{Tool, Unit};
use std::collections::BTreeSet;
use std::path::Path;

fn project() -> Project {
    Project::new(
        Tool::BunCheck,
        &[
            ("app/a.ts", "export const a = 1;\n"),
            ("app/tsconfig.json", "{}\n"),
        ],
    )
}

/// A project whose files are a minute old, so a judged run may keep its state: a file edited
/// within the current second keeps none.
fn aged() -> Project {
    let p = project();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    for file in &p.files {
        let file = std::fs::File::options()
            .append(true)
            .open(p.root().join(file))
            .expect("a project file");
        file.set_modified(old).expect("its time");
    }
    p
}

fn unit(p: &Project, incremental: bool) -> Unit {
    let mut unit = p.unit(Tool::BunCheck, &[], &[]);
    unit.incremental = incremental;
    unit
}

/// The state file each call named, in order.
fn state_files(p: &Project) -> Vec<String> {
    let calls = p.calls();
    let calls = calls.lines().filter(|line| !line.contains("--version"));
    let named = |line: &str| {
        let words: Vec<&str> = line.split(' ').collect();
        let at = words.iter().position(|word| *word == "--tsBuildInfoFile");
        at.and_then(|at| words.get(at + 1))
            .map(|word| (*word).to_owned())
    };
    calls.map(|line| named(line).unwrap_or_default()).collect()
}

#[test]
fn a_cold_check_names_a_private_state_file_that_is_gone_after_it() {
    let mut p = project();
    // A tsconfig that asks for state makes Bun keep it beside the tsconfig, unless the call names
    // a file.
    p.put(
        "app/tsconfig.json",
        "{ \"compilerOptions\": { \"incremental\": true } }\n",
    );
    let r = p.run(&unit(&p, false));
    assert_eq!(r.status(), Status::Passed, "{:?}", r.problems());
    let files = state_files(&p);
    assert_eq!(files.len(), 2, "a listing and a check: {}", p.calls());
    for file in &files {
        let file = Path::new(file);
        assert!(
            file.is_absolute() && !file.starts_with(p.root()),
            "{file:?}"
        );
        assert!(
            !file.parent().expect("its folder").exists(),
            "deleted after: {file:?}"
        );
    }
    assert_ne!(files[0], files[1], "each call has its own");
    assert!(!p.root().join("app/tsconfig.bun-check.tsbuildinfo").exists());
    assert!(!p.calls().contains("--incremental"));
}

#[test]
fn a_listing_never_reads_or_keeps_the_kept_state() {
    let p = project();
    let kept = Kept::new();
    let r = p.run_kept(&unit(&p, true), &kept);
    assert_eq!(r.status(), Status::Passed, "{:?}", r.problems());
    let calls = p.calls();
    let listing = calls.lines().find(|line| line.contains("--listFilesOnly"));
    let listing = listing.expect("a listing");
    assert!(!listing.contains("--incremental"), "{listing}");
    let files = state_files(&p);
    assert!(!Path::new(&files[0]).parent().expect("its folder").exists());
    let check = calls
        .lines()
        .find(|line| line.contains("--listFiles "))
        .expect("a check");
    assert!(check.contains("--incremental"), "{check}");
}

/// The status of a check whose stand-in prints `diag` and `summary` and exits `code`.
fn judged(diag: &str, summary: &str, code: i32) -> (Status, Vec<String>) {
    let p = project();
    p.set("diag", diag);
    p.set("summary", summary);
    p.set("code", &code.to_string());
    let r = p.run(&unit(&p, false));
    let codes = codes(&r).into_iter().map(str::to_owned).collect();
    (r.status(), codes)
}

#[test]
fn a_pass_needs_a_summary_that_proves_bun_covered_the_program() {
    let error = "a.ts(1,7): error TS2322: Type 'string' is not assignable to type 'number'.\n";
    let two = format!("{error}{error}");
    let found = "Found 1 error in 1 file, checked 1 file [1.00ms]\n";
    assert_eq!(
        judged("", "✓ No type errors in 1 file [1.00ms]\n", 0).0,
        Status::Passed
    );
    assert_eq!(judged(error, found, 1).0, Status::Failed);
    for (diag, summary, code, case) in [
        (
            "",
            "Skipped type checking 1 file because noCheck is on. No syntax errors. [1ms]\n",
            0,
            "a skipped check",
        ),
        (
            "",
            "✓ No type errors in 0 files [1.00ms]\n",
            0,
            "an empty check",
        ),
        (
            "",
            "✓ No type errors in 3 files across 2 projects [1ms]\n",
            0,
            "referenced projects",
        ),
        (
            "",
            "Could not finish checking 1 file, checked 0 files [1ms]\n",
            0,
            "an unfinished check",
        ),
        ("", "", 0, "no summary"),
        (
            error,
            "Found 1 error in 1 file, checked 0 files [1ms]\n",
            1,
            "errors from a check of no file",
        ),
        (
            error,
            "✓ No type errors in 1 file [1.00ms]\n",
            0,
            "an error with a clean exit",
        ),
        ("", found, 1, "an error exit with no error"),
        (two.as_str(), found, 1, "a count other than the summary's"),
        (
            "",
            "✓ No type errors in 1 file [1.00ms]\n",
            2,
            "an exit Bun does not use",
        ),
    ] {
        let (status, codes) = judged(diag, summary, code);
        assert_eq!(status, Status::NotRun, "{case}");
        assert_eq!(codes, ["FG9004"], "{case}");
    }
}

#[test]
fn a_pass_needs_bun_to_have_checked_every_claimed_source() {
    let mut p = project();
    p.put("app/b.ts", "export const b = 1;\n");
    p.set("inventory", "a.ts\nb.ts\n");
    let r = p.run(&unit(&p, false));
    assert_eq!(r.status(), Status::NotRun, "one file checked of two");
    p.set("summary", "✓ No type errors in 2 files [1.00ms]\n");
    let r = p.run(&unit(&p, false));
    assert_eq!(r.status(), Status::Passed, "{:?}", r.problems());
    assert_eq!(r.checked(), 2);
}

#[test]
fn the_pass_key_names_the_checker_its_version_and_whether_it_ran_with_state() {
    let p = project();
    let configs = BTreeSet::from(["app/tsconfig.json".to_owned()]);
    let key = |unit: &Unit| {
        let basis = fastgate_lint::run::basis(unit, p.root(), &configs);
        let basis = basis.expect("programs fastgate opens").expect("a basis");
        (basis.words, basis.reads.endings)
    };
    let warm = unit(&p, true);
    let cold = unit(&p, false);
    let mut tsc = cold.clone();
    tsc.tool = Tool::Tsc;
    tsc.version = "7.0.2".into();
    let mut newer = cold.clone();
    newer.version = "1.5.1".into();
    let keys = [key(&warm).0, key(&cold).0, key(&tsc).0, key(&newer).0];
    for (i, a) in keys.iter().enumerate() {
        for b in &keys[i + 1..] {
            assert_ne!(a, b);
        }
    }
    let failed = |unit| {
        let basis = fastgate_lint::run::basis(unit, p.root(), &configs);
        let basis = basis.expect("programs fastgate opens").expect("a basis");
        basis.stateless
    };
    assert_eq!(failed(&warm), key(&cold).0, "a failure speaks of both");
    assert_eq!(failed(&cold), key(&cold).0);
    // The resolution mode lives in the tsconfig, and every JSON file in the checkout counts by its
    // content.
    assert!(key(&cold).1.contains(&"json"));
}

#[test]
fn a_cold_failure_deletes_the_kept_state_and_a_cold_pass_keeps_it() {
    let p = aged();
    let kept = Kept::new();
    let warm = unit(&p, true);
    let cold = unit(&p, false);
    let found = |p: &Project| p.calls().contains("found-state");
    assert_eq!(p.run_kept(&warm, &kept).status(), Status::Passed);
    assert!(!found(&p));
    p.clear_calls();
    assert_eq!(p.run_kept(&warm, &kept).status(), Status::Passed);
    assert!(found(&p), "a judged run's state is used: {}", p.calls());
    assert_eq!(p.run_kept(&cold, &kept).status(), Status::Passed);
    p.clear_calls();
    assert_eq!(p.run_kept(&warm, &kept).status(), Status::Passed);
    assert!(found(&p), "a cold pass keeps it");
    p.set(
        "diag",
        "a.ts(1,7): error TS2322: Type 'string' is not assignable to type 'number'.\n",
    );
    p.set(
        "summary",
        "Found 1 error in 1 file, checked 1 file [1.00ms]\n",
    );
    p.set("code", "1");
    assert_eq!(p.run_kept(&cold, &kept).status(), Status::Failed);
    for file in ["diag", "summary", "code"] {
        std::fs::remove_file(p.root().join("app").join(file)).expect("the failure undone");
    }
    p.clear_calls();
    assert_eq!(p.run_kept(&warm, &kept).status(), Status::Passed);
    assert!(!found(&p), "a cold failure deleted it: {}", p.calls());
}

#[test]
fn another_bun_version_does_not_use_the_kept_state() {
    let p = aged();
    let kept = Kept::new();
    let warm = unit(&p, true);
    assert_eq!(p.run_kept(&warm, &kept).status(), Status::Passed);
    p.clear_calls();
    assert_eq!(p.run_kept(&warm, &kept).status(), Status::Passed);
    assert!(p.calls().contains("found-state"), "the same Bun uses it");
    p.set("version", "1.5.1\n");
    let mut newer = warm.clone();
    newer.version = "1.5.1".into();
    p.clear_calls();
    assert_eq!(p.run_kept(&newer, &kept).status(), Status::Passed);
    assert!(!p.calls().contains("found-state"), "{}", p.calls());
}
