//! Studio's tests through the test-code rules, read-only: the recognized test declarations by
//! language, with vendored and generated code apart, how many each rule finds, the files read
//! only in part, and a sample of tests on either side of the length limit, so a project can judge
//! the limit before it sets the rule to fail. Writes `target/parity/testcode-studio.md`.

use fast_gate_lint::Finding;
use fast_gate_parity::studio::Studio;
use fast_gate_testcode::wait::show;
use fast_gate_testcode::{Checked, Lang, Measured, Policy, Rule, Wait, check_file};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Where a file's code comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    Own,
    Vendored,
    Generated,
}

fn origin(path: &str, text: &str) -> Origin {
    let vendored = ["vendor", "vendored", "third_party", "third-party"];
    if path.split('/').any(|part| vendored.contains(&part)) {
        return Origin::Vendored;
    }
    let head = text
        .lines()
        .take(5)
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    let marks = [
        "@generated",
        "do not edit",
        "auto-generated",
        "automatically generated",
    ];
    if path.contains(".gen.") || marks.iter().any(|m| head.contains(m)) {
        return Origin::Generated;
    }
    Origin::Own
}

/// One file's results.
struct File {
    path: String,
    lang: Lang,
    origin: Origin,
    checked: Checked,
}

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

fn read_all(studio: &Studio) -> Vec<File> {
    let candidates: Vec<(String, Lang)> = studio
        .tracked()
        .into_iter()
        .filter_map(|f| {
            Lang::of(&f)
                .filter(|l| l.may_hold_tests(&f))
                .map(|l| (f, l))
        })
        .collect();
    let chunks: Vec<_> = candidates
        .chunks(candidates.len().div_ceil(16).max(1))
        .collect();
    std::thread::scope(|s| {
        let handles: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                s.spawn(|| {
                    chunk
                        .iter()
                        .filter_map(|(path, lang)| one(studio, path, *lang))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("a reader"))
            .collect()
    })
}

fn one(studio: &Studio, path: &str, lang: Lang) -> Option<File> {
    let text = std::fs::read_to_string(studio.root.join(path)).ok()?;
    let checked = check_file(path, lang, &text, &Policy::default()).expect("a grammar loads");
    if checked.tests.is_empty() && checked.waits.is_empty() && checked.broken.is_none() {
        return None;
    }
    Some(File {
        path: path.to_owned(),
        lang,
        origin: origin(path, &text),
        checked,
    })
}

fn count(findings: &[Finding], rule: &str) -> usize {
    findings
        .iter()
        .filter(|f| f.rule.as_deref() == Some(rule))
        .count()
}

fn rows(files: &[File]) -> BTreeMap<(Origin, &'static str), Row> {
    let mut rows: BTreeMap<(Origin, &'static str), Row> = BTreeMap::new();
    for f in files {
        let row = rows.entry((f.origin, f.lang.name())).or_default();
        row.files += 1;
        row.partial += usize::from(f.checked.broken.is_some());
        row.tests += f.checked.tests.len();
        for (i, rule) in RULES.iter().enumerate() {
            row.over[i] += count(&f.checked.findings, rule);
        }
        for t in &f.checked.tests {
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
fn sample(files: &[File], range: std::ops::RangeInclusive<usize>, per_lang: usize) -> String {
    let mut picked: BTreeMap<&str, Vec<(u64, &File, &Measured)>> = BTreeMap::new();
    for f in files.iter().filter(|f| f.origin == Origin::Own) {
        for t in f
            .checked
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
    let files = read_all(&studio);
    let tests: usize = files.iter().map(|f| f.checked.tests.len()).sum();
    assert!(
        tests > 0,
        "no recognized test declaration in {}",
        studio.root.display()
    );
    for f in &files {
        let over = f
            .checked
            .tests
            .iter()
            .filter(|t| t.lines.steps > 40)
            .count();
        let found = count(&f.checked.findings, "test-length");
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
    report.push_str(&table(&rows(&files)));
    report.push_str("\n## Just below the limit: 36–40 lines of steps\n\n");
    report.push_str(&sample(&files, 36..=40, 3));
    report.push_str("\n## Just above the limit: 41–45 lines of steps\n\n");
    report.push_str(&sample(&files, 41..=45, 3));
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/parity");
    std::fs::create_dir_all(&dir).expect("report folder");
    std::fs::write(dir.join("testcode-studio.md"), report).expect("report");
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

fn wait_rows(files: &[File]) -> BTreeMap<(Origin, &'static str), WaitRow> {
    let mut rows: BTreeMap<(Origin, &'static str), WaitRow> = BTreeMap::new();
    for f in files.iter().filter(|f| !f.checked.waits.is_empty()) {
        let row = rows.entry((f.origin, f.lang.name())).or_default();
        row.files += 1;
        for w in &f.checked.waits {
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

fn wait_table(files: &[File]) -> String {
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

fn by_call(files: &[File]) -> String {
    let mut calls: BTreeMap<(&str, &str), (usize, f64)> = BTreeMap::new();
    for f in files {
        for w in f.checked.waits.iter().filter(|w| !w.faked) {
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
fn costliest(files: &[File], n: usize, callback: bool) -> String {
    let mut all: Vec<(&File, &Wait, f64)> = files
        .iter()
        .flat_map(|f| f.checked.waits.iter().map(move |w| (f, w)))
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
    let files = read_all(&studio);
    let deadline = "the_ordinary_outer_deadline_interrupts_work_before_its_next_segment_check";
    let found = files.iter().flat_map(|f| &f.checked.waits).any(|w| {
        w.rule == Rule::TestRealClock
            && w.test.as_deref() == Some(deadline)
            && w.millis == Some(84_000.0)
    });
    assert!(found, "the 85-second deadline case is not found");
    let mut report = format!(
        "# Studio's waits on the real clock\n\n{}. Durations are the literals the code spells, not measured times.\n\n",
        studio.described()
    );
    report.push_str(&wait_table(&files));
    report.push_str("\n## By call\n\n");
    report.push_str(&by_call(&files));
    report.push_str("\n## The ten costliest in a test's own flow, by literal duration\n\n");
    report.push_str(&costliest(&files, 10, false));
    report.push_str(
        "\n## The five longest inside a callback or a task, which cost only as long as a test waits for them\n\n",
    );
    report.push_str(&costliest(&files, 5, true));
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/parity");
    std::fs::create_dir_all(&dir).expect("report folder");
    std::fs::write(dir.join("testcode-waits-studio.md"), report).expect("report");
}
