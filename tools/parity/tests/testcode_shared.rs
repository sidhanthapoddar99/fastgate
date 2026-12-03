//! Studio's state shared between parallel runs, through the test-code rules, read-only: fixed
//! ports, fixed paths, environment changes nothing restores, and fixed database names, by
//! language with vendored and generated code apart, the worst ten, and every finding for the
//! cross-check with the broker's isolation audit. Writes
//! `target/parity/testcode-shared-studio.md`.

use fastgate_parity::studio::Studio;
use fastgate_testcode::{Rule, Share, shares_in_file};
use std::collections::BTreeMap;
use std::fmt::Write;
use testcode::{File, Origin, read_findings, write_report};

mod testcode;

type SharedFile = File<Vec<Share>>;

const RULES: [Rule; 4] = [
    Rule::TestFixedPort,
    Rule::TestSharedPath,
    Rule::TestGlobalEnv,
    Rule::TestSharedDatabase,
];

fn all(files: &[SharedFile]) -> Vec<(&SharedFile, &Share)> {
    files
        .iter()
        .flat_map(|f| f.analysis.iter().map(move |s| (f, s)))
        .collect()
}

fn table(files: &[SharedFile]) -> String {
    let mut rows: BTreeMap<(Origin, &str), (usize, [usize; 4])> = BTreeMap::new();
    for f in files {
        let row = rows.entry((f.origin, f.lang.name())).or_default();
        row.0 += 1;
        for s in &f.analysis {
            let i = RULES
                .iter()
                .position(|r| *r == s.rule)
                .expect("a shared-state rule");
            row.1[i] += 1;
        }
    }
    let mut out = String::from(
        "| Origin | Language | Files | `test-fixed-port` | `test-shared-path` | `test-global-env` | `test-shared-database` |\n|---|---|---|---|---|---|---|\n",
    );
    for ((origin, lang), (n, c)) in rows {
        writeln!(
            out,
            "| {origin:?} | {lang} | {n} | {} | {} | {} | {} |",
            c[0], c[1], c[2], c[3]
        )
        .expect("write");
    }
    out
}

/// How each rule's findings split: bound or connected, where a path lands.
fn kinds(files: &[SharedFile]) -> String {
    let mut by: BTreeMap<(&str, String), usize> = BTreeMap::new();
    for (_, s) in all(files) {
        let how = match s.place {
            Some(spot) => format!("{spot:?}"),
            None => format!("{:?}", s.act),
        };
        *by.entry((s.rule.id(), how)).or_default() += 1;
    }
    let mut out = String::from("| Rule | Kind | Findings |\n|---|---|---|\n");
    for ((rule, how), n) in by {
        writeln!(out, "| {rule} | {how} | {n} |").expect("write");
    }
    out
}

fn line(f: &SharedFile, s: &Share) -> String {
    let test = s
        .test
        .as_deref()
        .map_or_else(|| "(helper)".to_owned(), |t| format!("`{t}`"));
    format!(
        "| {} | {:?} | {} | `{}` | {test} | `{}:{}` |",
        s.rule.id(),
        s.act,
        s.what,
        s.call,
        f.path,
        s.line
    )
}

const HEAD: &str =
    "| Rule | Act | What collides | Call | Test | Where |\n|---|---|---|---|---|---|\n";

/// The ten likeliest to collide: what a test takes before what it reaches, a database or a
/// port before a path; Studio's own code before vendored code.
fn worst(files: &[SharedFile], n: usize) -> String {
    let mut list = all(files);
    list.sort_by(|a, b| {
        (a.0.origin, a.1.weight(), &a.0.path, a.1.line).cmp(&(
            b.0.origin,
            b.1.weight(),
            &b.0.path,
            b.1.line,
        ))
    });
    let mut out = String::from(HEAD);
    for (f, s) in list.into_iter().take(n) {
        out.push_str(&line(f, s));
        out.push('\n');
    }
    out
}

/// Every finding, worst first, for the record and the cross-check with the isolation audit.
fn every(files: &[SharedFile]) -> String {
    worst(files, usize::MAX)
}

#[test]
fn studios_shared_state_through_the_test_code_rules() {
    let studio = Studio::locate();
    let inventory = read_findings(&studio, shares_in_file);
    let files = &inventory.files;
    assert!(
        !all(files).is_empty(),
        "no shared state found in {}",
        studio.root.display()
    );
    let mut report = format!(
        "# Studio's state shared between parallel runs\n\n{}. Only what the code spells with literals is judged.\n\n",
        studio.described()
    );
    report.push_str(&inventory.coverage());
    report.push_str(&table(files));
    report.push_str("\n## By kind\n\n");
    report.push_str(&kinds(files));
    report.push_str("\n## The worst ten\n\n");
    report.push_str(&worst(files, 10));
    report.push_str("\n## Every finding, worst first\n\n");
    report.push_str(&every(files));
    write_report("testcode-shared-studio.md", &report);
}
