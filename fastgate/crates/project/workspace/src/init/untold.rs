//! Parts whose manifests say nothing about tests, and that have test files all the same. The reader
//! of the config stops at a test file that nothing runs, so the boundary says what is true: the
//! project's tool runs them, the parts below do, or nothing that fastgate knows.

use super::links::{Lane, family};
use super::tree::within;
use super::{Part, Scan, Suite, Tests};
use crate::config::form::facts::{Globs, is_test};
use crate::config::form::keys::words::Language;
use crate::config::keys::target::Runner;
use std::cell::{Cell, RefCell};
use std::cmp::Reverse;

/// Whose tests the files of a part hold.
enum Holds {
    None,
    /// The first test that no other part runs.
    Own(String),
    /// Only tests that other parts run.
    Others,
}

pub(super) fn settle(scan: &mut Scan<'_>, lanes: &[Lane]) {
    // What a part leaves to the parts below it is known once those are settled.
    let mut order: Vec<usize> = (0..scan.parts.len()).collect();
    order.sort_by_key(|one| Reverse(scan.parts[*one].at().len()));
    for one in order {
        let Tests::Unnamed(tool) = scan.parts[one].tests else {
            continue;
        };
        let tests = match (holds(scan, &scan.parts[one], &lanes[one]), tool) {
            (Holds::None, _) => continue,
            (Holds::Own(_), Some(_)) => Tests::Suite(Suite::default()),
            (Holds::Own(test), None) => {
                let part = &scan.parts[one];
                let (source, way) = (part.source.clone(), way(part.language));
                let why =
                    format!("nothing in the project says what runs its tests, such as `{test}`");
                scan.leave(&source, why);
                Tests::Off(way)
            }
            (Holds::Others, _) => Tests::Off("other parts run the tests in here".to_owned()),
        };
        let part = &mut scan.parts[one];
        part.runner = tool.filter(|_| matches!(tests, Tests::Suite(_)));
        part.tests = tests;
    }
}

fn holds(scan: &Scan<'_>, part: &Part, lane: &Lane) -> Holds {
    let globs = Globs::new(lane.paths.iter().map(String::as_str));
    let runs = |other: &&Part| {
        other.runner.is_some()
            && family(other.language) == family(part.language)
            && !within(part.at(), other.at())
    };
    let others: Vec<&Part> = scan.parts.iter().filter(runs).collect();
    let (seen, own) = (Cell::new(false), RefCell::new(None));
    // The reader looks at the folders too that the scan takes for test data.
    let from = if lane.is_alone(part) { part.at() } else { "" };
    scan.facts.any_file(from, &|file| {
        if !shows_test(part.language, file) || !globs.holds(file) {
            return false;
        }
        seen.set(true);
        let taken = others.iter().any(|other| within(file, other.at()));
        if !taken {
            own.replace(Some(file.to_owned()));
        }
        !taken
    });
    match (own.into_inner(), seen.get()) {
        (Some(test), _) => Holds::Own(test),
        (None, true) => Holds::Others,
        (None, false) => Holds::None,
    }
}

/// Whether some test tool of the language takes the file for a test by its name.
fn shows_test(language: Language, file: &str) -> bool {
    let tools: &[Runner] = match family(language) {
        "python" => &[Runner::Pytest],
        "js" => &[Runner::Bun, Runner::Jest],
        _ => &[],
    };
    tools.iter().any(|tool| is_test(*tool, file))
}

/// What a person does to have the tests run.
fn way(language: Language) -> String {
    match language {
        Language::Python => {
            "nothing here names pytest; take this line out to run the tests with it".to_owned()
        }
        _ => format!(
            "no test tool was found; name one in languages/{}.yaml, then take this line out",
            language.word()
        ),
    }
}
