//! The files in a store that fastgate 0.7.1 wrote. An update that reads or names one of them in
//! another way loses every pass, or brings back one that a red run had ended.

use super::*;
use fastgate_base::hex;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// A key as a look makes it, the pass that 0.7.1 stored under it, and the mark of its red end.
const SELECTOR: &str = "7ebd65758ef0050d7a557eb700cf6753a4758d80920db74cd06b9151d5c213fb";
const PASS_FILE: &str =
    "pass-a959311997957e2e3cb1e0583ae27e4aa725af76c172017e5c2615f51c685fb5.json";
const RED_FILE: &str = "pass-c036ac3cb70a22545f1a75d0dc086099ff0f20fc57822205ceb9914c95bfea18.json";
const RED: &str = "1798079121466-25533-25570-0-red";
/// The mark of an end of all passes of `t`.
const ENDED_FILE: &str =
    "pass-3052db02d34525a940cb0bd88fbc900f533a10c26ab52b4bbc05f2e1130695d0.json";

/// The digest of the cases that the pass proved, and that of their names.
const CASES: &str = "5af38c32c67dc2bfbc9c97273175edbf1d6ef066042fbc14c46973f8de038223";
const NAMES: &str = "992e3ddef0cc7da657a1e35ee5bc86597440ab43573ef5c827598878de440295";

/// The text of a pass of `t`, stored at the second `saved` by the run `run` in `checkout`.
fn pass_text(selector: &str, (saved, run): (u64, &str), checkout: &str) -> String {
    format!(
        "{{\"selector\":\"{selector}\",\"run_id\":\"{run}\",\
         \"saved\":{{\"secs_since_epoch\":{saved},\"nanos_since_epoch\":173468999}},\
         \"counts\":{{\"passed\":1,\"skipped\":0}},\"checkout\":\"{checkout}\",\
         \"verdict\":{{\"target\":\"t\",\
         \"cases\":\"{CASES}\",\
         \"names\":\"{NAMES}\"}}}}"
    )
}

fn digest(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn file_of(text: &str) -> String {
    format!("pass-{}.json", digest(text))
}

struct Old(Verdict);

impl Old {
    /// The store with one pass that 0.7.1 stored a moment ago.
    fn new() -> Self {
        let old = Self(Verdict::new());
        old.pass(PASS_FILE, SELECTOR);
        old
    }

    fn lay(&self, name: &str, text: &str) {
        let bytes = format!("{}\n{text}", digest(text));
        fs::write(self.0.fixture.store.folder().join(name), bytes).unwrap();
    }

    fn pass(&self, name: &str, selector: &str) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let root = self.0.root.to_str().unwrap();
        self.lay(
            name,
            &pass_text(selector, (now.as_secs() - 1, "old"), &digest(root)),
        );
    }

    /// What a look finds, and the selector of the key that it looked with.
    fn look(&self) -> (bool, String) {
        let failed = failed();
        let key = self.0.look(&failed);
        let stamps = Stamps::default();
        let hit = matches!(self.0.lookup(&key, 0), Lookup::Hit(pass) if pass.origin == "old");
        let attempt = self.0.attempt(&key);
        for made in [Within::Checkout, Within::Project] {
            let taken = self.0.passes("a look");
            let taken = taken.accept(&attempt, keys(&key, &failed), made, &stamps);
            assert_eq!(taken.is_ok(), hit, "{made:?}: {taken:?}");
        }
        (hit, key.selector)
    }
}

fn failed() -> VerdictKey {
    VerdictKey {
        target: "t".into(),
        selector: SELECTOR.into(),
        parts: BTreeMap::new(),
        environment: BTreeMap::new(),
        facts: BTreeMap::new(),
    }
}

#[test]
fn a_pass_of_an_older_version_answers_until_one_of_its_marks_ended_it() {
    assert_eq!(Old::new().look(), (true, SELECTOR.into()));
    let marks = [
        (" since ", RED),
        (" since ", "run-7-0"),
        (" ended ", "run-7-1"),
        (" started ", "run-7-2"),
    ];
    for (word, id) in marks {
        let old = Old::new();
        let file = match word {
            " since " => RED_FILE.to_owned(),
            " ended " => ENDED_FILE.to_owned(),
            _ => {
                let checkout = digest(old.0.root.to_str().unwrap());
                file_of(&format!("{SELECTOR} started in {checkout}"))
            }
        };
        old.lay(&file, &format!("\"{id}\""));
        let marked = format!("{SELECTOR}{word}{id}");
        assert_eq!(old.look(), (false, marked.clone()), "{word}{id}");
        // The pass that 0.7.1 stored after the mark lies under the key that holds it.
        old.pass(&file_of(&marked), &marked);
        assert_eq!(old.look(), (true, marked), "{word}{id}");
    }
}

/// An older version that runs beside this one reads what this one writes.
#[test]
fn a_pass_and_a_red_mark_are_written_as_an_older_version_reads_them() {
    let v = Verdict::new();
    let key = failed();
    let mut pass = v.pass("new");
    pass.cases.exact = CASES.into();
    pass.names = Some(NAMES.into());
    pass.cases.steady = None;
    let passes = v.passes("run");
    let of = keys(&key, &key);
    passes
        .store(&v.attempt(&key), of, pass, Vec::new())
        .unwrap();
    passes.fail(&key, None).unwrap();
    let text = |name: &str| {
        let text = fs::read_to_string(v.fixture.store.folder().join(name)).unwrap();
        let (seal, text) = text.split_once('\n').unwrap();
        assert_eq!(seal, digest(text), "{name}");
        text.to_owned()
    };
    let stored = text(PASS_FILE);
    let saved: serde_json::Value = serde_json::from_str(&stored).unwrap();
    let saved = &saved["saved"];
    let nanos = format!("\"nanos_since_epoch\":{}", saved["nanos_since_epoch"]);
    let expected = pass_text(
        SELECTOR,
        (saved["secs_since_epoch"].as_u64().unwrap(), "new"),
        &digest(v.root.to_str().unwrap()),
    );
    let expected = expected.replace("\"nanos_since_epoch\":173468999", &nanos);
    assert_eq!(stored, expected);
    let red = text(RED_FILE);
    assert!(
        red.starts_with("\"run-") && red.ends_with("-red\""),
        "{red}"
    );
}
