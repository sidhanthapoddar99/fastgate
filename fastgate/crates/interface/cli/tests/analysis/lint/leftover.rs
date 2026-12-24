//! What an earlier run left in the queue's RAM folder is not this check's fault.

use super::{RUFF, common, fixture, fs};

/// Leaves the claim of a run that has ended, over a folder that is not the claimed one. The next
/// run cannot sweep it, and its launcher says so on stderr.
const LEAVE: &str = r#"
queue=${TMPDIR%/run-*}
if [ ! -e "$queue/run-7" ]; then
    mkdir -m 700 "$queue/run-7"
    sed 's/"run-0"/"run-7"/' "$queue/.claim-run-0" > "$queue/.claim-run-7"
fi
out='[]'"#;

#[test]
fn a_leftover_that_cannot_be_swept_is_named_and_the_check_keeps_its_verdict() {
    if common::guard_off() {
        return;
    }
    let sample = fixture();
    let app = sample.dir.path().join("app");
    fs::write(app.join("ruff"), RUFF.replace("out='[]'", LEAVE)).unwrap();
    fs::write(app.join("a.py"), "first edit\n").unwrap();
    let first = sample.run(&["lint", "--json"]);
    common::assert_json_exit(&first, 0);
    assert!(!common::stderr(&first).contains("could not sweep"));

    for (words, exit) in [(&["lint", "--json"][..], 0), (&["lint"], 0)] {
        fs::write(app.join("a.py"), format!("an edit for {words:?}\n")).unwrap();
        let out = sample.run(words);
        let said = common::stderr(&out);
        assert_eq!(common::code(&out), exit, "{}{said}", common::stdout(&out));
        assert!(
            said.contains("could not sweep claimed temporary folder .claim-run-7"),
            "{said}"
        );
    }
}
