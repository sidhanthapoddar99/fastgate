//! Parts sharing a Cargo build need a pre-build snapshot even without a prepare step.

use super::{
    Checkout, DECLARED, LEAF2_ASSERT_3, ONE_THREAD, assert_no_stale_warning,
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

#[test]
fn both_parts_store_and_reuse_after_one_clean_build() {
    let checkout = checkout();
    let first = run(&checkout);
    assert_no_stale_warning(&first);
    assert_eq!(checkout.builds().len(), 1, "{first}");
    for part in target(&first, "pair")["parts"].as_array().unwrap() {
        assert!(
            part["cache"]["why"]
                .as_str()
                .unwrap()
                .contains("a verified pass was stored"),
            "{part}"
        );
    }
    let second = run(&checkout);
    for part in target(&second, "pair")["parts"].as_array().unwrap() {
        assert_eq!(part["cache"]["state"], "reused", "{part}");
        assert!(part["reused"]["origin"].is_string(), "{part}");
    }
    assert_eq!(checkout.builds().len(), 1);
}

#[test]
fn edit_after_snapshot_before_cargo_build_forces_a_fresh_followup() {
    let mut checkout = checkout();
    checkout.path = fixture::cargo_shim(
        checkout.tools.path(),
        r#"
if [ "$1" = test ]; then
    for arg in "$@"; do
        if [ "$arg" = --no-run ]; then
            if [ ! -e .git/edited ]; then
                echo '// edited before Cargo reads the shared source' >> mathlib/src/lib.rs
            fi
            echo "$*" >> .git/edited
        fi
    done
fi
"#,
    );
    let builds = || {
        std::fs::read_to_string(checkout.dir.join(".git/edited"))
            .unwrap()
            .lines()
            .count()
    };
    let first = run(&checkout);
    assert_eq!(builds(), 1);
    let borrower = target(&first, "pair")["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["name"] == "leaf2")
        .unwrap();
    assert!(
        borrower["cache"]["why"]
            .as_str()
            .unwrap()
            .contains("used another target's build, so its pass was not stored"),
        "{borrower}"
    );
    assert_one_stale_warning(&first, &["leaf2"]);
    let second = run(&checkout);
    assert!(
        builds() >= 2,
        "the follow-up must rebuild the edited source"
    );
    assert_no_stale_warning(&second);
    for part in target(&second, "pair")["parts"].as_array().unwrap() {
        assert!(part["reused"].is_null(), "{part}");
    }
}
