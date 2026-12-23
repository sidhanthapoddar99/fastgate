//! In a checkout with no build folder yet, the first run makes one. When that folder's parent
//! holds a file the targets read, making it must not cost them their passes, while a name that
//! the tests or the build make there still does.

use super::{
    Checkout, DECLARED, LEAF2_ASSERT_3, ONE_THREAD, PASS_3, USES_MATHLIB, assert_no_stale_warning,
    leaf_test_running_once, stale_cause, targets,
};
use crate::common::{target, write};
use serde_json::Value;

const LEAVES: [&str; 2] = ["leaf", "leaf2"];

/// Two leaves that both read `read`, with `leaf`'s library source and any Cargo settings.
fn reading(read: &str, share: &str, leaf: &str, cargo: Option<&str>) -> Checkout {
    let settings = format!("{DECLARED}reads = ['{read}']\n");
    let config = format!("{share}{}", targets(&LEAVES, &settings));
    let crates = [
        ("mathlib", "", PASS_3),
        ("leaf", USES_MATHLIB, leaf),
        ("leaf2", USES_MATHLIB, LEAF2_ASSERT_3),
    ];
    Checkout::new(&config, &crates, |root| {
        write(root, read, "good\n");
        if let Some(cargo) = cargo {
            write(root, ".cargo/config.toml", cargo);
            write(root, ".gitignore", "/kept/made/\n");
        }
    })
}

pub(super) fn stored(doc: &Value, name: &str) -> bool {
    let why = target(doc, name)["cache"]["why"].as_str();
    why.is_some_and(|why| why.contains("a verified pass was stored"))
}

/// The first run of `names` stores every pass, and the next one builds nothing.
pub(super) fn assert_first_run_counts(checkout: &Checkout, names: &[&str]) {
    let (first, exit) = checkout.run(names);
    assert_eq!(exit, 0, "{first}");
    assert_no_stale_warning(&first);
    for name in names {
        assert!(stored(&first, name), "{name}: {first}");
    }
    let builds = checkout.builds().len();
    let (next, exit) = checkout.run(names);
    assert_eq!(exit, 0, "{next}");
    for name in names {
        assert_eq!(target(&next, name)["cache"]["state"], "reused", "{next}");
    }
    assert_eq!(checkout.builds().len(), builds, "{next}");
}

#[test]
fn a_cold_build_beside_a_read_at_the_top_keeps_every_pass() {
    for share in [ONE_THREAD, ""] {
        let checkout = reading("data.txt", share, LEAF2_ASSERT_3, None);
        assert_first_run_counts(&checkout, &LEAVES);
    }
}

/// A run of one target has no coordinator that looks first.
#[test]
fn a_cold_build_of_one_target_beside_its_read_keeps_its_pass() {
    let checkout = reading("data.txt", "", LEAF2_ASSERT_3, None);
    assert_first_run_counts(&checkout, &["leaf"]);
}

/// The looks before and after a shared step both hold the folder, so the step is not blamed for it.
#[test]
fn a_cold_build_after_a_shared_step_keeps_every_pass() {
    let step = "[step.prep]\ncommand = ['true']\ninputs = ['Cargo.toml']\n";
    let settings = format!("needs = ['prep']\n{DECLARED}reads = ['data.txt']\n");
    let crates = [
        ("mathlib", "", PASS_3),
        ("leaf", USES_MATHLIB, LEAF2_ASSERT_3),
        ("leaf2", USES_MATHLIB, LEAF2_ASSERT_3),
    ];
    let config = format!("{step}{}", targets(&LEAVES, &settings));
    let checkout = Checkout::new(&config, &crates, |root| write(root, "data.txt", "good\n"));
    assert_first_run_counts(&checkout, &LEAVES);
}

/// The folder is the one Cargo names, wherever it is and whatever its name.
#[test]
fn a_cold_build_in_a_named_folder_beside_a_read_keeps_every_pass() {
    let named = "[build]\ntarget-dir = 'kept/made/deep'\n";
    let checkout = reading("kept/data.txt", ONE_THREAD, LEAF2_ASSERT_3, Some(named));
    assert_first_run_counts(&checkout, &LEAVES);
    assert!(checkout.dir.join("kept/made/deep").is_dir());
    assert!(!checkout.dir.join("target").exists());
}

/// A file that a test makes, and removes again, shows only in the folder's stamp. `leaf2` may
/// have read it, so it stores no pass. The read is at the top, which the warning names as `.`.
#[test]
fn a_name_made_and_removed_beside_a_read_still_costs_the_pass() {
    let leaf = leaf_test_running_once(
        r#"std::fs::write(root.join("passing"), "1").unwrap();
        std::fs::remove_file(root.join("passing")).unwrap();"#,
    );
    let checkout = reading("data.txt", ONE_THREAD, &leaf, None);
    let (doc, exit) = checkout.run(&LEAVES);
    assert_eq!(exit, 0, "{doc}");
    for name in LEAVES {
        assert!(!stored(&doc, name), "{name}: {doc}");
    }
    let cause = stale_cause(&doc);
    assert!(cause.contains("a name was made or removed"), "{cause}");
    assert!(cause.contains("(.)"), "names the top: {cause}");
}

/// A target that reuses its pass builds nothing, so a new checkout gets no build folder for it.
#[test]
fn a_reused_pass_makes_no_build_folder() {
    let checkout = reading("data.txt", ONE_THREAD, LEAF2_ASSERT_3, None);
    assert_first_run_counts(&checkout, &LEAVES);
    let built = checkout.dir.join("target");
    std::fs::remove_dir_all(&built).unwrap();
    let (doc, exit) = checkout.run(&LEAVES);
    assert_eq!(exit, 0, "{doc}");
    for name in LEAVES {
        assert_eq!(target(&doc, name)["cache"]["state"], "reused", "{doc}");
    }
    assert!(!built.exists(), "{doc}");
}
