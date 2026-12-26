//! A run that finds a stored pass and does not use it says why.

use super::*;
use fastgate_reuse::compiled::{CompiledDigest, CompiledInputs};
use sha2::{Digest, Sha256};

/// Two checks, and a file outside the checkout that the build of the first one reads.
fn checkout() -> (Checkout, std::path::PathBuf) {
    let c = Checkout::new(["t", "u"].map(str::to_owned).to_vec(), |_| "read.txt");
    let file = c.dir.path().join("read-by-the-build");
    fs::write(&file, "before").unwrap();
    (c, file)
}

/// Runs the check `t.unit`, narrowed by `scoped`, with its working files in `folder`. Its build read
/// `file`. Gives what its note says.
fn ran(c: &Checkout, scoped: &BTreeMap<String, TargetConfig>, folder: &str, file: &Path) -> String {
    let names = ["t.unit".to_owned()];
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim(folder);
    let mut run = c.run_of(scoped, &c.home, &dir, &languages);
    let decided = run.decide_all(&c.asked(&names));
    assert!(decided.reused.is_empty(), "the pass was used");
    run.mark("t.unit", Mark::Start);
    let mut report = passing_report(&names);
    let read = CompiledDigest::File(Sha256::digest(fs::read(file).unwrap()).into());
    report.targets[0].compiled_inputs = Some(CompiledInputs {
        files: BTreeMap::from([(file.to_owned(), read)]),
        ..Default::default()
    });
    run.finish(&report, Ok(())).notes["t.unit"].why.clone()
}

#[track_caller]
fn names_the_file(note: &str, start: &str) {
    assert!(note.starts_with(start), "{note}");
    assert!(note.contains("read-by-the-build"), "{note}");
    assert!(note.contains("changed"), "{note}");
}

#[test]
fn a_pass_that_is_there_and_does_not_count_says_why() {
    let (c, file) = checkout();
    let first = ran(&c, &NONE, "first", &file);
    assert!(
        first.contains("there is no matching verified pass"),
        "{first}"
    );
    assert!(first.contains("a verified pass was stored"), "{first}");
    fs::write(&file, "after").unwrap();
    let second = ran(&c, &NONE, "second", &file);
    names_the_file(&second, "the matching pass was not used: ");
}

#[test]
fn a_part_of_a_target_says_why_its_own_pass_does_not_count() {
    let (c, file) = checkout();
    let part = narrowed(&c);
    ran(&c, &part, "first", &file);
    fs::write(&file, "after").unwrap();
    let second = ran(&c, &part, "second", &file);
    names_the_file(
        &second,
        "the matching pass of the packages that the change reaches (u) was not used: ",
    );
}

#[test]
fn a_part_of_a_target_says_why_the_whole_targets_pass_does_not_count() {
    let (c, file) = checkout();
    ran(&c, &NONE, "first", &file);
    fs::write(&file, "after").unwrap();
    let second = ran(&c, &narrowed(&c), "second", &file);
    names_the_file(
        &second,
        "the matching pass of the packages that the change reaches (u) was not used: ",
    );
}
