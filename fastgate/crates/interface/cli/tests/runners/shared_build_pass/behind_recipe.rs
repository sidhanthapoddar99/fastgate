//! Checks that share one build behind a recipe. What the recipe makes costs none of them its pass,
//! also not the one that the recipe runs for, and an edit of what it reads costs each of them one.

use super::{Checkout, assert_no_stale_warning};
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, commit, target, write};
use serde_json::Value;

const CRATES: [&str; 4] = ["t1", "t2", "t3", "t4"];
const CHECKS: [&str; 4] = ["rust.t1", "rust.t2", "rust.t3", "rust.t4"];
const RECIPE: &str = "run: [sh, -c, 'mkdir -p gen; cat seed > gen/made']\nreads: [seed]\n\
                      writes: [gen/made]\n";
const READS: &str =
    "#[test]\nfn reads() { assert!(include_str!(\"../../gen/made\").starts_with(\"good\")); }\n";

/// A crate for each check, each of which includes what the recipe `make` makes.
fn checkout() -> Checkout {
    let sample = Sample::new();
    let root = sample.dir.path().to_owned();
    // The template's own config has the form of before.
    std::fs::remove_dir_all(root.join(".fastgate")).expect("removed");
    let _ = std::fs::remove_file(root.join("fastgate.toml"));
    let group =
        |name| format!("  {name}: {{ packages: [{name}], programs: [lib], recipes: [make] }}\n");
    let boundary = format!(
        "language: rust\npaths: ['t*/**', Cargo.toml, Cargo.lock]\nlint: false\nformat: false\n\
         typecheck: false\ncase-limit: 2m\ntest:\n{}",
        CRATES.map(group).concat()
    );
    write(&root, ".fastgate/fastgate.yaml", "");
    write(&root, ".fastgate/recipes/make.yaml", RECIPE);
    write(&root, ".fastgate/boundaries/rust.yaml", &boundary);
    write(&root, ".gitignore", "/target\n/gen/\n");
    write(&root, "seed", "good");
    write_workspace(&root, &CRATES.map(|name| (name, "", READS)));
    generate_lockfile(&root);
    commit(&root, "four crates behind a recipe");
    Checkout::at(sample, root)
}

/// One green run of the four: how many reused a pass, and how many stored one.
#[track_caller]
fn run(checkout: &Checkout) -> (Value, (usize, usize)) {
    let (report, exit) = checkout.run(&CHECKS);
    assert_eq!(exit, 0, "{report}");
    let count = |is: &dyn Fn(&Value) -> bool| {
        let rows = CHECKS.iter().map(|name| target(&report, name));
        rows.filter(|row| is(row)).count()
    };
    let stored = |row: &Value| {
        let why = row["cache"]["why"].to_string();
        why.contains("a verified pass was stored")
    };
    let kept = (count(&|row| !row["reused"].is_null()), count(&stored));
    (report, kept)
}

#[test]
fn an_edit_of_what_the_recipe_reads_costs_one_run() {
    let checkout = checkout();
    for seed in ["good", "good, and edited", "good, and edited again"] {
        write(&checkout.dir, "seed", seed);
        let built = checkout.builds().len();
        let (report, kept) = run(&checkout);
        assert_eq!(checkout.builds().len(), built + 1, "one build: {report}");
        assert_eq!(kept, (0, 4), "{seed}: {report}");
        assert_no_stale_warning(&report);
        let (report, kept) = run(&checkout);
        assert_eq!(kept, (4, 0), "{seed}: {report}");
    }
}
