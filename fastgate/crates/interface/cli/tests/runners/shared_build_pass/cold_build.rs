//! In a checkout with no build folder yet, the first run makes one. When that folder's parent
//! holds a file the checks read, making it must not cost them their passes, while a name that
//! the tests or the build make there still does.

use super::{
    Checkout, LEAF2_ASSERT_3, LEAVES, assert_no_stale_warning, leaf_test_running_once, stale_cause,
    two_crates, two_groups,
};
use crate::common::{target, write};
use serde_json::Value;

/// Two leaves that both read `read`, with `leaf`'s library source and any Cargo settings.
fn reading(read: &str, leaf: &str, cargo: Option<&str>) -> Checkout {
    let groups = two_groups(&format!(", reads: [{read}]"));
    let crates = two_crates(leaf, LEAF2_ASSERT_3);
    Checkout::new(&groups, &crates, |root| {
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

/// A check that reuses its pass builds nothing, so a new checkout gets no build folder for it.
#[test]
fn a_cold_build_beside_a_read_at_the_top_keeps_every_pass_and_a_reused_one_makes_no_folder() {
    for one_thread in [true, false] {
        let checkout = reading("data.txt", LEAF2_ASSERT_3, None);
        let checkout = if one_thread {
            checkout.one_thread()
        } else {
            checkout
        };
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
}

/// A run of one check has no coordinator that looks first.
#[test]
fn a_cold_build_of_one_check_beside_its_read_keeps_its_pass() {
    let checkout = reading("data.txt", LEAF2_ASSERT_3, None);
    assert_first_run_counts(&checkout, &["rust.leaf"]);
}

/// The looks before and after a shared recipe both hold the folder, so the recipe is not blamed.
#[test]
fn a_cold_build_after_a_shared_step_keeps_every_pass() {
    let prep = "run: [sh, -c, ': > prep.out']\nreads: ['Cargo.toml']\nwrites: ['prep.out']\n";
    let groups = two_groups(", recipes: [prep], reads: ['data.txt']");
    let crates = two_crates(LEAF2_ASSERT_3, LEAF2_ASSERT_3);
    let checkout =
        Checkout::with_recipes(&[("recipes/prep.yaml", prep)], &groups, &crates, |root| {
            write(root, "data.txt", "good\n");
            write(root, ".gitignore", "/target\n/prep.out\n");
        });
    assert_first_run_counts(&checkout, &LEAVES);
}

/// The folder is the one Cargo names, wherever it is and whatever its name.
#[test]
fn a_cold_build_in_a_named_folder_beside_a_read_keeps_every_pass() {
    let named = "[build]\ntarget-dir = 'kept/made/deep'\n";
    let checkout = reading("kept/data.txt", LEAF2_ASSERT_3, Some(named)).one_thread();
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
    let checkout = reading("data.txt", &leaf, None).one_thread();
    let (doc, exit) = checkout.run(&LEAVES);
    assert_eq!(exit, 0, "{doc}");
    for name in LEAVES {
        assert!(!stored(&doc, name), "{name}: {doc}");
    }
    let cause = stale_cause(&doc);
    assert!(cause.contains("a name was made or removed"), "{cause}");
    assert!(cause.contains("(.)"), "names the top: {cause}");
}
