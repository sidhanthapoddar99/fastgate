//! A run that finds a stored pass and does not use it says why.

use super::*;
use fastgate_reuse::compiled::{CompiledDigest, CompiledInputs};
use sha2::{Digest, Sha256};

/// Runs the only target of `c` with its working files in `folder`. The build read `file`. Gives
/// what the target's note says.
fn ran(c: &Checkout, folder: &str, file: &Path) -> String {
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim(folder);
    let mut run = c.run(&c.home, &dir, &languages);
    let decided = run.decide_all(&c.asked(&c.names));
    assert!(decided.reused.is_empty(), "the pass was used");
    let mut report = passing_report(&c.names);
    let read = CompiledDigest::File(Sha256::digest(fs::read(file).unwrap()).into());
    report.targets[0].compiled_inputs = Some(CompiledInputs {
        files: BTreeMap::from([(file.to_owned(), read)]),
        ..Default::default()
    });
    run.finish(&report, Ok(())).notes[&c.names[0]].why.clone()
}

#[test]
fn a_pass_that_is_there_and_does_not_count_says_why() {
    let c = Checkout::new(vec!["alpha".into()], |_| "input");
    let file = c.dir.path().join("read-by-the-build");
    fs::write(&file, "before").unwrap();
    let first = ran(&c, "first", &file);
    assert!(
        first.contains("there is no matching verified pass"),
        "{first}"
    );
    assert!(first.contains("a verified pass was stored"), "{first}");

    fs::write(&file, "after").unwrap();
    let second = ran(&c, "second", &file);
    assert!(
        second.contains("the matching pass was not used"),
        "{second}"
    );
    assert!(second.contains("read-by-the-build"), "{second}");
    assert!(second.contains("changed"), "{second}");
}
