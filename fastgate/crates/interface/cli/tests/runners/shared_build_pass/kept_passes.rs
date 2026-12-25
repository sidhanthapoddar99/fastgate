//! A clean run keeps every pass it proved, in a serial run too; a workspace with member globs shares
//! its metadata; and the warning about a change during the run comes only to a check whose build may
//! be older than its inputs, and names the files.

use super::{
    Checkout, LEAF2_ASSERT_3, PASS_3, USES_MATHLIB, assert_no_stale_warning,
    assert_one_stale_warning, groups, stale_cause,
};
use crate::common::cargo::write_crate;
use crate::common::{assert_reused, target, write};

/// Whoever builds for the group must name its compiler for the others. Their cases start as soon as
/// Cargo ends, and the question must not end them.
#[test]
fn naming_the_compiler_for_another_check_leaves_running_cases_alone() {
    let names = ["rust.a", "rust.b", "rust.c", "rust.d"];
    let slow =
        "#[test]\nfn waits() { std::thread::sleep(std::time::Duration::from_millis(600)); }\n";
    let crates = [
        ("mathlib", "", PASS_3),
        ("a", USES_MATHLIB, slow),
        ("b", USES_MATHLIB, slow),
        ("c", USES_MATHLIB, slow),
        ("d", USES_MATHLIB, LEAF2_ASSERT_3),
    ];
    let checkout = Checkout::new(&groups(&["a", "b", "c", "d"], ""), &crates, |_| {});
    checkout.sample.machine("cpu=4");
    let (doc, exit) = checkout.run(&[&names[..], &["--why"]].concat());
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(checkout.builds().len(), 1, "{doc}");
    for name in names {
        assert_eq!(target(&doc, name)["cases"]["passed"], 1, "{doc}");
    }
    let note = target(&doc, "rust.d")["cache"]["why"]
        .as_str()
        .unwrap_or("");
    assert!(note.contains("a verified pass was stored"), "{doc}");
}

#[test]
fn serial_run_stores_every_cacheable_pass_in_one_run() {
    let names: Vec<String> = (1..=6).map(|i| format!("t{i:02}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let checks: Vec<String> = names.iter().map(|name| format!("rust.{name}")).collect();
    let checks: Vec<&str> = checks.iter().map(String::as_str).collect();
    let prep = "run: ['true']\n";
    let all_groups = format!(
        "{}{}",
        groups(&names[..2], ", recipes: [prep]"),
        groups(&names[2..], "")
    );
    let mut crates = vec![("mathlib", "", PASS_3)];
    crates.extend(
        names
            .iter()
            .map(|name| (*name, USES_MATHLIB, LEAF2_ASSERT_3)),
    );
    let checkout =
        Checkout::with_recipes(&[("recipes/prep.yaml", prep)], &all_groups, &crates, |_| {})
            .one_thread();
    let args = [&["--why"], &*checks].concat();

    let (first, exit1) = checkout.run(&args);
    assert_eq!(exit1, 0, "{first}");
    assert!(
        first["diagnostics"]
            .as_array()
            .is_some_and(|list| list.iter().any(|d| d["code"] == "FG6015")),
        "expected serial run diagnostic FG6015: {first}"
    );
    assert_no_stale_warning(&first);
    // One build for the two targets that need the recipe, one for the rest.
    let builds = checkout.builds();
    assert_eq!(builds.len(), 2, "{builds:?}");

    let stored = checks[2..]
        .iter()
        .filter(|name| {
            target(&first, name)["cache"]["why"]
                .as_str()
                .unwrap_or("")
                .contains("a verified pass was stored")
        })
        .count();
    assert_eq!(
        stored, 4,
        "all four cacheable targets in a serial run must store passes in run 1: {first}"
    );

    let asked = checkout.metadata().len();
    let (second, exit2) = checkout.run(&args);
    assert_eq!(exit2, 0, "{second}");
    assert_reused(&second, &checks[2..]);
    // Only a command can change what the tools say, so the targets whose passes are reused take
    // the answers of the one before.
    let asked = checkout.metadata().len() - asked;
    assert!(asked <= 4, "{asked} questions, two targets ran: {second}");
}

#[test]
fn a_workspace_with_member_globs_asks_for_its_metadata_once() {
    let names = ["t01", "t02", "t03"];
    let checkout = Checkout::new(&groups(&names, ""), &[], |root| {
        write(
            root,
            "Cargo.toml",
            "[workspace]\nresolver = '3'\nmembers = ['crates/t[01]*']\nexclude = ['crates/skip*']\n",
        );
        for name in names {
            write_crate(root, &format!("crates/{name}"), "", "#[test]\nfn ok() {}\n");
        }
    })
    .one_thread();
    let (doc, exit) = checkout.run(&["rust.t01", "rust.t02", "rust.t03", "--no-cache"]);
    assert_eq!(exit, 0, "{doc}");
    let meta = checkout.metadata();
    assert_eq!(
        meta.len(),
        1,
        "single-component glob workspace must share cargo metadata across all checks: {meta:?}"
    );
}

#[test]
fn own_crate_writes_skip_fg6034_while_shared_crate_writes_name_up_to_three_files() {
    // Part A: each check writes only inside its own crate -> NO FG6034 warning.
    let names = ["a", "b", "c"];
    let workspace = |tests: [&str; 3]| {
        let mut crates = vec![("mathlib", "", PASS_3)];
        crates.extend(std::iter::zip(names, tests).map(|(name, test)| (name, USES_MATHLIB, test)));
        Checkout::new(&groups(&names, ""), &crates, |_| {}).one_thread()
    };
    let words = ["rust.a", "rust.b", "rust.c", "--why"];
    let own_write = r#"#[test]
fn witness() {
    assert_eq!(mathlib::value(), 3);
    std::fs::write("out.txt", "x").unwrap();
}
"#;
    let (doc, exit) = workspace([own_write; 3]).run(&words);
    assert_eq!(exit, 0, "{doc}");
    assert_no_stale_warning(&doc);

    // Part B: `a` writes four files into shared `mathlib` -> `b` and `c` get ONE FG6034
    // naming up to three changed files and the actionable advice.
    let shared_write = r#"#[test]
fn witness() {
    assert_eq!(mathlib::value(), 3);
    let mathlib = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("mathlib");
    for n in 1..=4 {
        std::fs::write(mathlib.join(format!("out{n}.txt")), "x").unwrap();
    }
}
"#;
    let checkout = workspace([shared_write, LEAF2_ASSERT_3, LEAF2_ASSERT_3]);
    let (doc2, exit2) = checkout.run(&words);
    assert_eq!(exit2, 0, "{doc2}");
    assert_one_stale_warning(&doc2, &["rust.b", "rust.c"]);
    let cause = stale_cause(&doc2);
    for file in ["mathlib/out1.txt", "mathlib/out2.txt", "mathlib/out3.txt"] {
        assert!(
            cause.contains(file),
            "FG6034 must name changed file `{file}`: {cause}"
        );
    }
    assert!(
        !cause.contains("mathlib/out4.txt"),
        "FG6034 must cap named files at three: {cause}"
    );
    assert!(
        cause.contains("run again if you edited them") && cause.contains(".fastignore"),
        "FG6034 must include edit/test advice: {cause}"
    );
}
