//! Studio's tests through the test-code rules, read-only: the recognized test declarations by
//! language, with vendored and generated code apart, how many each rule finds, the files read
//! only in part, and a sample of tests on either side of the length limit, so a project can judge
//! the limit before it sets the rule to fail. Writes `target/parity/testcode-studio.md`.

use fastgate_lint::Finding;
use fastgate_parity::studio::Studio;
use fastgate_testcode::wait::show;
use fastgate_testcode::{
    Checked, Lang, Measured, Policy, Rule, Wait, check_file, shares_in_file, waits_in_file,
};
use testcode::{File, Origin, read_all, read_findings, write_report};

mod testcode;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Default)]
struct Row {
    files: usize,
    partial: usize,
    tests: usize,
    over: [usize; 3],
    buckets: [usize; 5],
}

const BUCKETS: [(usize, &str); 5] = [
    (20, "≤20"),
    (40, "21–40"),
    (60, "41–60"),
    (100, "61–100"),
    (usize::MAX, ">100"),
];
const RULES: [&str; 3] = ["test-length", "test-logic", "test-file-length"];

type InventoryFile = File<Checked>;
type WaitFile = File<Vec<Wait>>;

fn inventory_file(path: &str, lang: Lang, text: &str) -> Result<Option<Checked>, String> {
    let checked = check_file(path, lang, text, &Policy::default())?;
    let keep = !checked.tests.is_empty()
        || !checked.waits.is_empty()
        || !checked.shares.is_empty()
        || checked.broken.is_some();
    Ok(keep.then_some(checked))
}

fn count(findings: &[Finding], rule: &str) -> usize {
    findings
        .iter()
        .filter(|f| f.rule.as_deref() == Some(rule))
        .count()
}

fn rows(files: &[InventoryFile]) -> BTreeMap<(Origin, &'static str), Row> {
    let mut rows: BTreeMap<(Origin, &'static str), Row> = BTreeMap::new();
    for f in files {
        let row = rows.entry((f.origin, f.lang.name())).or_default();
        row.files += 1;
        row.partial += usize::from(f.analysis.broken.is_some());
        row.tests += f.analysis.tests.len();
        for (i, rule) in RULES.iter().enumerate() {
            row.over[i] += count(&f.analysis.findings, rule);
        }
        for t in &f.analysis.tests {
            let b = BUCKETS
                .iter()
                .position(|(top, _)| t.lines.steps <= *top)
                .unwrap_or(4);
            row.buckets[b] += 1;
        }
    }
    rows
}

fn table(rows: &BTreeMap<(Origin, &'static str), Row>) -> String {
    let mut out = String::from(
        "| Origin | Language | Files | Partly parsed | Recognized test declarations | test-length | test-logic | test-file-length |",
    );
    for (_, label) in BUCKETS {
        write!(out, " steps {label} |").expect("write");
    }
    out.push_str("\n|---|---|---|---|---|---|---|---|---|---|---|---|---|\n");
    for ((origin, lang), r) in rows {
        write!(
            out,
            "| {origin:?} | {lang} | {} | {} | {} | {} | {} | {} |",
            r.files, r.partial, r.tests, r.over[0], r.over[1], r.over[2]
        )
        .expect("write");
        for n in r.buckets {
            write!(out, " {n} |").expect("write");
        }
        out.push('\n');
    }
    out
}

/// Up to `per_lang` own tests per language whose steps lie in `range`, picked by a fixed hash of
/// their place so the sample is spread and the same on every run.
fn sample(
    files: &[InventoryFile],
    range: std::ops::RangeInclusive<usize>,
    per_lang: usize,
) -> String {
    let mut picked: BTreeMap<&str, Vec<(u64, &InventoryFile, &Measured)>> = BTreeMap::new();
    for f in files.iter().filter(|f| f.origin == Origin::Own) {
        for t in f
            .analysis
            .tests
            .iter()
            .filter(|t| range.contains(&t.lines.steps))
        {
            let mut h = DefaultHasher::new();
            (&f.path, t.line).hash(&mut h);
            picked
                .entry(f.lang.name())
                .or_default()
                .push((h.finish(), f, t));
        }
    }
    let mut out = String::from("| Steps | Data | Test | Where |\n|---|---|---|---|\n");
    for list in picked.values_mut() {
        list.sort_by_key(|(h, _, _)| *h);
        for (_, f, t) in list.iter().take(per_lang) {
            writeln!(
                out,
                "| {} | {} | `{}` | `{}:{}` |",
                t.lines.steps, t.lines.data, t.name, f.path, t.line
            )
            .expect("write");
        }
    }
    out
}

#[test]
fn studios_tests_through_the_test_code_rules() {
    let studio = Studio::locate();
    let inventory = read_all(&studio, inventory_file);
    let files = &inventory.files;
    let tests: usize = files.iter().map(|f| f.analysis.tests.len()).sum();
    assert!(
        tests > 0,
        "no recognized test declaration in {}",
        studio.root.display()
    );
    for f in files {
        let over = f
            .analysis
            .tests
            .iter()
            .filter(|t| t.lines.steps > 40)
            .count();
        let found = count(&f.analysis.findings, "test-length");
        assert!(
            found <= over,
            "{}: {found} findings for {over} tests over the limit",
            f.path
        );
    }
    let mut report = format!(
        "# Studio's tests through the test-code rules\n\n{}. Default limits. A count of recognized test declarations, not of the cases each runner collects.\n\n",
        studio.described()
    );
    report.push_str(&inventory.coverage());
    report.push_str(&table(&rows(files)));
    report.push_str("\n## Just below the limit: 36–40 lines of steps\n\n");
    report.push_str(&sample(files, 36..=40, 3));
    report.push_str("\n## Just above the limit: 41–45 lines of steps\n\n");
    report.push_str(&sample(files, 41..=45, 3));
    write_report("testcode-studio.md", &report);
}

#[derive(Default)]
struct WaitRow {
    files: usize,
    sleeps: usize,
    real_clock: usize,
    faked: usize,
    callback: usize,
    unknown: usize,
    millis: f64,
}

fn wait_rows(files: &[WaitFile]) -> BTreeMap<(Origin, &'static str), WaitRow> {
    let mut rows: BTreeMap<(Origin, &'static str), WaitRow> = BTreeMap::new();
    for f in files {
        let row = rows.entry((f.origin, f.lang.name())).or_default();
        row.files += 1;
        for w in &f.analysis {
            let reported = !w.faked;
            row.sleeps += usize::from(reported && w.rule == Rule::TestSleep);
            row.real_clock += usize::from(reported && w.rule == Rule::TestRealClock);
            row.faked += usize::from(w.faked);
            row.callback += usize::from(reported && w.in_callback);
            row.unknown += usize::from(reported && w.millis.is_none());
            row.millis += w.millis.filter(|_| reported).unwrap_or(0.0);
        }
    }
    rows
}

fn wait_table(files: &[WaitFile]) -> String {
    let mut out = String::from(
        "| Origin | Language | Files with a wait | `test-sleep` | `test-real-clock` | Free under a fake clock in force | In a callback or task | No literal duration | Literal total |\n|---|---|---|---|---|---|---|---|---|\n",
    );
    for ((origin, lang), r) in wait_rows(files) {
        writeln!(
            out,
            "| {origin:?} | {lang} | {} | {} | {} | {} | {} | {} | {} |",
            r.files,
            r.sleeps,
            r.real_clock,
            r.faked,
            r.callback,
            r.unknown,
            show(r.millis)
        )
        .expect("write");
    }
    out
}

fn by_call(files: &[WaitFile]) -> String {
    let mut calls: BTreeMap<(&str, &str), (usize, f64)> = BTreeMap::new();
    for f in files {
        for w in f.analysis.iter().filter(|w| !w.faked) {
            let e = calls.entry((f.lang.name(), w.call.as_str())).or_default();
            e.0 += 1;
            e.1 += w.millis.unwrap_or(0.0);
        }
    }
    let mut out =
        String::from("| Language | Call | Reported | Literal total |\n|---|---|---|---|\n");
    for ((lang, call), (n, ms)) in calls {
        writeln!(out, "| {lang} | `{call}` | {n} | {} |", show(ms)).expect("write");
    }
    out
}

/// The `n` reported waits with the longest literal durations, inside a callback or not.
fn costliest(files: &[WaitFile], n: usize, callback: bool) -> String {
    let mut all: Vec<(&WaitFile, &Wait, f64)> = files
        .iter()
        .flat_map(|f| f.analysis.iter().map(move |w| (f, w)))
        .filter(|(_, w)| !w.faked && w.in_callback == callback)
        .filter_map(|(f, w)| w.millis.map(|ms| (f, w, ms)))
        .collect();
    all.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.path.cmp(&b.0.path)));
    let mut out = String::from("| Literal | Rule | Call | Test | Where |\n|---|---|---|---|---|\n");
    for (f, w, ms) in all.into_iter().take(n) {
        let test = w
            .test
            .as_deref()
            .map_or_else(|| "(helper)".to_owned(), |t| format!("`{t}`"));
        let (rule, call, path, line) = (w.rule.id(), &w.call, &f.path, w.line);
        writeln!(
            out,
            "| {} | {rule} | `{call}` | {test} | `{path}:{line}` |",
            show(ms)
        )
        .expect("write");
    }
    out
}

#[test]
fn studios_waits_through_the_test_code_rules() {
    let studio = Studio::locate();
    let inventory = read_findings(&studio, waits_in_file);
    let files = &inventory.files;
    let deadline = "the_ordinary_outer_deadline_interrupts_work_before_its_next_segment_check";
    let found = files.iter().flat_map(|f| &f.analysis).any(|w| {
        w.rule == Rule::TestRealClock
            && w.test.as_deref() == Some(deadline)
            && w.millis == Some(84_000.0)
    });
    assert!(found, "the 85-second deadline case is not found");
    let mut report = format!(
        "# Studio's waits on the real clock\n\n{}. Durations are the literals the code spells, not measured times.\n\n",
        studio.described()
    );
    report.push_str(&inventory.coverage());
    report.push_str(&wait_table(files));
    report.push_str("\n## By call\n\n");
    report.push_str(&by_call(files));
    report.push_str("\n## The ten costliest in a test's own flow, by literal duration\n\n");
    report.push_str(&costliest(files, 10, false));
    report.push_str(
        "\n## The five longest inside a callback or a task, which cost only as long as a test waits for them\n\n",
    );
    report.push_str(&costliest(files, 5, true));
    write_report("testcode-waits-studio.md", &report);
}

#[test]
fn an_unreadable_test_file_is_listed_and_marks_the_coverage_incomplete() {
    let dir = tempfile::tempdir().expect("a folder");
    let root = dir.path();
    std::fs::create_dir_all(root.join("tests")).expect("tests/");
    std::fs::write(
        root.join("tests/test_good.py"),
        "def test_one():\n    assert True\n",
    )
    .expect("a test");
    std::fs::write(
        root.join("tests/test_bad.py"),
        b"def test_two():\n    x = '\xff'\n",
    )
    .expect("a test");
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .expect("git runs");
        assert!(ok.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "tests"]);
    let studio = Studio {
        root: root.to_path_buf(),
    };
    let inventory = read_all(&studio, inventory_file);
    assert_eq!(inventory.files.len(), 1);
    assert_eq!(inventory.unread.len(), 1, "{:?}", inventory.unread);
    assert_eq!(inventory.unread[0].0, "tests/test_bad.py");
    assert_eq!(
        read_findings(&studio, waits_in_file).unread,
        inventory.unread
    );
    assert_eq!(
        read_findings(&studio, shares_in_file).unread,
        inventory.unread
    );
    let coverage = inventory.coverage();
    assert!(
        coverage.contains("Coverage incomplete") && coverage.contains("tests/test_bad.py"),
        "{coverage}"
    );
}
