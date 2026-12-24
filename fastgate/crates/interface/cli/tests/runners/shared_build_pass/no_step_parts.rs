//! Parts sharing a Cargo build need a pre-build snapshot even without a prepare step.

use super::{
    Checkout, DECLARED, LEAF2_ASSERT_3, ONE_THREAD, PASS_3, assert_no_stale_warning,
    assert_one_stale_warning, targets,
};
use crate::common::{fixture, target};
use serde_json::Value;

fn checkout() -> Checkout {
    let parts = targets(
        &["leaf", "leaf2"],
        &format!("selection = 'opt-in'\n{DECLARED}"),
    );
    let config =
        format!("{ONE_THREAD}{parts}[target.pair]\nrunner = 'parts'\nparts = ['leaf','leaf2']\n");
    Checkout::two_leaves(&config, LEAF2_ASSERT_3, LEAF2_ASSERT_3)
}

fn run(checkout: &Checkout) -> Value {
    let (doc, exit) = checkout.run(&["pair", "--why"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(
        target(&doc, "pair")["parts"].as_array().unwrap().len(),
        2,
        "{doc}"
    );
    doc
}

/// Each file below `.git` is out of sight of the parts: `armed` asks the next build for one edit of
/// the shared source, after the parts were looked at and before Cargo reads it.
#[test]
fn both_parts_store_and_reuse_but_not_after_an_edit_between_the_look_and_the_build() {
    let mut checkout = checkout();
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
    let parts = |doc: &Value| target(doc, "pair")["parts"].as_array().unwrap().clone();
    let why = |part: &Value| part["cache"]["why"].as_str().unwrap_or("").to_owned();

    let first = run(&checkout);
    assert_no_stale_warning(&first);
    assert_eq!(builds(), 1, "{first}");
    for part in parts(&first) {
        assert!(why(&part).contains("a verified pass was stored"), "{part}");
    }
    for part in parts(&run(&checkout)) {
        assert_eq!(part["cache"]["state"], "reused", "{part}");
        assert!(part["reused"]["origin"].is_string(), "{part}");
    }
    assert_eq!(builds(), 1);

    let source = checkout.dir.join("mathlib/src/lib.rs");
    std::fs::write(&source, format!("{PASS_3}// another version\n")).unwrap();
    std::fs::write(git.join("armed"), "").unwrap();
    let edited = run(&checkout);
    assert_eq!(builds(), 2, "{edited}");
    let used = "used another target's build, so its pass was not stored";
    let mut borrowers = parts(&edited);
    borrowers.retain(|part| why(part).contains(used));
    assert_eq!(borrowers.len(), 1, "{edited}");
    assert_one_stale_warning(&edited, &[borrowers[0]["name"].as_str().unwrap()]);
    let after = run(&checkout);
    assert!(builds() >= 3, "the next run must rebuild the edited source");
    assert_no_stale_warning(&after);
    for part in parts(&after) {
        assert!(part["reused"].is_null(), "{part}");
    }
}
