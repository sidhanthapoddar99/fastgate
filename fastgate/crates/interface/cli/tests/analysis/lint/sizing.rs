use super::{common, fixture, fs};

/// The queue's first ask is a guess for every tool, and no edit of a file changes it.
#[test]
fn each_lint_asks_for_the_memory_of_a_first_run() {
    if common::guard_off() {
        return;
    }
    let sample = fixture();
    let source = sample.dir.path().join("app/a.py");
    for text in ["first edit\n", "another edit\n"] {
        fs::write(&source, text).unwrap();
        let (doc, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
        assert_eq!(common::code(&out), 0, "{doc}");
        assert_eq!(doc["admission"]["memory_bytes"], 512 << 20, "{doc}");
    }
}
