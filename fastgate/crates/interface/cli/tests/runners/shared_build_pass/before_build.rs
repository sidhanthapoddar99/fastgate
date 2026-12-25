//! Checks that share a Cargo build need a look at their files before it, or an edit between that look
//! and the build would leave a wrong pass.

use super::{
    Checkout, LEAF2_ASSERT_3, LEAVES, PASS_3, assert_no_stale_warning, assert_one_stale_warning,
};
use crate::common::{fixture, target};
use serde_json::Value;

fn run(checkout: &Checkout) -> Value {
    let (doc, exit) = checkout.run(&["rust.leaf", "rust.leaf2", "--why"]);
    assert_eq!(exit, 0, "{doc}");
    doc
}

/// Each file below `.git` is out of sight of the checks: `armed` asks the next build for one edit of
/// the shared source, after the checks were looked at and before Cargo reads it.
#[test]
fn both_checks_store_and_reuse_but_not_after_an_edit_between_the_look_and_the_build() {
    let mut checkout = Checkout::two_leaves("", LEAF2_ASSERT_3, LEAF2_ASSERT_3).one_thread();
    checkout.path = fixture::cargo_shim(
        checkout.tools.path(),
        r#"
if [ "$1" = test ]; then
    for arg in "$@"; do
        if [ "$arg" = --no-run ]; then
            if rm .git/armed 2>/dev/null; then
                echo '// edited before Cargo reads the shared source' >> mathlib/src/lib.rs
            fi
            echo "$*" >> .git/built
        fi
    done
fi
"#,
    );
    let git = checkout.dir.join(".git");
    let builds = || {
        let built = std::fs::read_to_string(git.join("built")).unwrap();
        built.lines().count()
    };
    let rows = |doc: &Value| LEAVES.map(|name| target(doc, name).clone());
    let why = |row: &Value| row["cache"]["why"].as_str().unwrap_or("").to_owned();

    let first = run(&checkout);
    assert_no_stale_warning(&first);
    assert_eq!(builds(), 1, "{first}");
    for row in rows(&first) {
        assert!(why(&row).contains("a verified pass was stored"), "{row}");
    }
    for row in rows(&run(&checkout)) {
        assert_eq!(row["cache"]["state"], "reused", "{row}");
        assert!(row["reused"]["origin"].is_string(), "{row}");
    }
    assert_eq!(builds(), 1);

    let source = checkout.dir.join("mathlib/src/lib.rs");
    std::fs::write(&source, format!("{PASS_3}// another version\n")).unwrap();
    std::fs::write(git.join("armed"), "").unwrap();
    let edited = run(&checkout);
    assert_eq!(builds(), 2, "{edited}");
    let used = "used another target's build, so its pass was not stored";
    let mut borrowers = rows(&edited).to_vec();
    borrowers.retain(|row| why(row).contains(used));
    assert_eq!(borrowers.len(), 1, "{edited}");
    assert_one_stale_warning(&edited, &[borrowers[0]["name"].as_str().unwrap()]);
    let after = run(&checkout);
    assert!(builds() >= 3, "the next run must rebuild the edited source");
    assert_no_stale_warning(&after);
    for row in rows(&after) {
        assert!(row["reused"].is_null(), "{row}");
    }
}
