//! What the test-code reports share: Studio's test files read through the library, each with
//! where its code comes from.

use fast_gate_parity::studio::Studio;
use fast_gate_testcode::{Checked, Lang, Policy, check_file};

/// Where a file's code comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    Own,
    Vendored,
    Generated,
}

pub fn origin(path: &str, text: &str) -> Origin {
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
pub struct File {
    pub path: String,
    pub lang: Lang,
    pub origin: Origin,
    pub checked: Checked,
}

pub fn read_all(studio: &Studio) -> Vec<File> {
    let candidates: Vec<(String, Lang)> = studio
        .tracked()
        .into_iter()
        .filter_map(|f| Lang::of(&f).filter(|l| l.is_test_code(&f)).map(|l| (f, l)))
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
    if checked.tests.is_empty()
        && checked.waits.is_empty()
        && checked.shares.is_empty()
        && checked.broken.is_none()
    {
        return None;
    }
    Some(File {
        path: path.to_owned(),
        lang,
        origin: origin(path, &text),
        checked,
    })
}

/// Writes a report under the harness's `target/parity/`.
pub fn write_report(name: &str, report: &str) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/parity");
    std::fs::create_dir_all(&dir).expect("report folder");
    std::fs::write(dir.join(name), report).expect("report");
}
