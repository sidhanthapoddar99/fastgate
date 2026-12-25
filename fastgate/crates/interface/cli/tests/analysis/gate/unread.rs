//! A config that does not load ends the gate as it ends every other command: with exit 2, because
//! nobody could check anything before the file is right.

use crate::common::{Sample, code, commit, stderr, stdout};

#[test]
fn a_config_that_does_not_load_ends_the_gate_as_every_other_command() {
    let sample = Sample::new();
    sample.write(".fastgate/fastgate.yaml", "totally-broken: 123\n");
    commit(sample.dir.path(), "a key that is none");
    for words in [&["check"][..], &["plan"], &["run"], &["gate", "--all"]] {
        let (doc, out) = sample.json(words);
        assert_eq!(code(&out), 2, "{words:?}: {doc}");
        assert_eq!(doc["exit_code"], 2, "{words:?}: {doc}");
        assert_eq!(doc["diagnostics"][0]["code"], "FG2010", "{words:?}: {doc}");
    }
    let out = sample.run(&["gate", "--all"]);
    let said = format!("{}{}", stdout(&out), stderr(&out));
    assert_eq!(code(&out), 2, "{said}");
    let says = "fastgate gate did not start, because its config does not load (exit 2)";
    assert!(said.contains(says), "{said}");
}
