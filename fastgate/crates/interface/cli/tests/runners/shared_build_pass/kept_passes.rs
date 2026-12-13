//! A clean run keeps every pass it proved, with parts and in a serial run too; a workspace with
//! member globs shares its metadata; and the warning about a change during the run comes only to a
//! target whose build may be older than its inputs, and names the files.

use super::{
    Checkout, DECLARED, LEAF2_ASSERT_3, ONE_THREAD, PASS_3, USES_MATHLIB, assert_no_stale_warning,
    assert_one_stale_warning, stale_cause, targets,
};
use crate::common::cargo::write_crate;
use crate::common::{target, write};

#[test]
fn part_building_for_group_lets_plain_targets_store_every_pass() {
    let config = "
[share]
cpu = '1'
[target.a1]
runner = 'rust'
packages = ['a']
lib = true
selection = 'opt-in'
[target.b1]
runner = 'rust'
packages = ['b']
lib = true
selection = 'opt-in'
[target.aa]
runner = 'parts'
parts = ['a1', 'b1']
[target.c]
runner = 'rust'
packages = ['c']
lib = true
cache-inputs = 'declared'
[target.d]
runner = 'rust'
packages = ['a']
lib = true
cache-inputs = 'declared'
";
    let crates = [
        ("mathlib", "", PASS_3),
        ("a", USES_MATHLIB, LEAF2_ASSERT_3),
        ("b", USES_MATHLIB, LEAF2_ASSERT_3),
        ("c", USES_MATHLIB, LEAF2_ASSERT_3),
    ];
    let checkout = Checkout::new(config, &crates, |_| {});
    let (doc, exit) = checkout.run(&["aa", "c", "d", "--why"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(checkout.builds().len(), 1, "{doc}");
    assert_no_stale_warning(&doc);

    let mut stored = 0;
    for name in ["c", "d"] {
        let why = target(&doc, name)["cache"]["why"].as_str().unwrap_or("");
        if why.contains("a verified pass was stored") {
            stored += 1;
        }
    }
    assert_eq!(
        stored, 2,
        "both plain targets sharing the part's group build must store their passes: {doc}"
    );

    let (second, second_exit) = checkout.run(&["aa", "c", "d", "--why"]);
    assert_eq!(second_exit, 0, "{second}");
    for name in ["c", "d"] {
        let state = target(&second, name)["cache"]["state"]
            .as_str()
            .unwrap_or("");
        assert!(
            matches!(state, "reused" | "sampled"),
            "plain target `{name}` must match its stored pass on run 2: {second}"
        );
    }
}

/// Three of the four targets may build for the group and store nothing themselves, so whoever
/// builds must name its compiler for the fourth. Their cases start as soon as Cargo ends, and the
/// question must not end them.
#[test]
fn naming_the_compiler_for_another_target_leaves_running_cases_alone() {
    let names = ["a", "b", "c", "d"];
    let config = format!(
        "[share]\ncpu = '4'\n{}{}",
        targets(&names[..3], ""),
        targets(&names[3..], DECLARED)
    );
    let slow =
        "#[test]\nfn waits() { std::thread::sleep(std::time::Duration::from_millis(600)); }\n";
    let crates = [
        ("mathlib", "", PASS_3),
        ("a", USES_MATHLIB, slow),
        ("b", USES_MATHLIB, slow),
        ("c", USES_MATHLIB, slow),
        ("d", USES_MATHLIB, LEAF2_ASSERT_3),
    ];
    let checkout = Checkout::new(&config, &crates, |_| {});
    let (doc, exit) = checkout.run(&["a", "b", "c", "d", "--why"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(checkout.builds().len(), 1, "{doc}");
    for name in names {
        assert_eq!(target(&doc, name)["cases"]["passed"], 1, "{doc}");
    }
    let note = target(&doc, "d")["cache"]["why"].as_str().unwrap_or("");
    assert!(note.contains("a verified pass was stored"), "{doc}");
}

#[test]
fn serial_run_stores_every_cacheable_pass_in_one_run() {
    let names: Vec<String> = (1..=17).map(|i| format!("t{i:02}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let config = format!(
        "{ONE_THREAD}[step.prep]\ncommand = ['true']\n{}{}",
        targets(&names[..2], &format!("needs = ['prep']\n{DECLARED}")),
        targets(&names[2..], DECLARED)
    );
    let mut crates = vec![("mathlib", "", PASS_3)];
    crates.extend(
        names
            .iter()
            .map(|name| (*name, USES_MATHLIB, LEAF2_ASSERT_3)),
    );
    let checkout = Checkout::new(&config, &crates, |_| {});
    let args = [&["--why"], &*names].concat();

    let (first, exit1) = checkout.run(&args);
    assert_eq!(exit1, 0, "{first}");
    assert!(
        first["diagnostics"]
            .as_array()
            .is_some_and(|list| list.iter().any(|d| d["code"] == "FG6015")),
        "expected serial run diagnostic FG6015: {first}"
    );
    assert_no_stale_warning(&first);
    // One build for the two targets that need the step, one for the rest.
    let builds = checkout.builds();
    assert_eq!(builds.len(), 2, "{builds:?}");

    let stored = names[2..]
        .iter()
        .filter(|name| {
            target(&first, name)["cache"]["why"]
                .as_str()
                .unwrap_or("")
                .contains("a verified pass was stored")
        })
        .count();
    assert_eq!(
        stored, 15,
        "all 15 cacheable targets in a serial run must store passes in run 1: {first}"
    );

    let asked = checkout.metadata().len();
    let (second, exit2) = checkout.run(&args);
    assert_eq!(exit2, 0, "{second}");
    let mut ran = 2;
    for name in &names[2..] {
        let state = target(&second, name)["cache"]["state"]
            .as_str()
            .unwrap_or("");
        assert!(
            matches!(state, "reused" | "sampled"),
            "serial target `{name}` must match its stored pass on run 2: {second}"
        );
        ran += usize::from(state == "sampled");
    }
    // Only a command can change what the tools say, so the targets whose passes are reused take
    // the answers of the one before.
    let asked = checkout.metadata().len() - asked;
    assert!(
        asked <= ran + 2,
        "{asked} questions, {ran} targets ran: {second}"
    );
}

#[test]
fn a_workspace_with_member_globs_asks_for_its_metadata_once() {
    let names = ["t01", "t02", "t03"];
    let config = format!("{ONE_THREAD}{}", targets(&names, ""));
    let checkout = Checkout::new(&config, &[], |root| {
        write(
            root,
            "Cargo.toml",
            "[workspace]\nresolver = '3'\nmembers = ['crates/t[01]*']\nexclude = ['crates/skip*']\n",
        );
        for name in names {
            write_crate(root, &format!("crates/{name}"), "", "#[test]\nfn ok() {}\n");
        }
    });
    let (doc, exit) = checkout.run(&["t01", "t02", "t03", "--no-cache"]);
    assert_eq!(exit, 0, "{doc}");
    let meta = checkout.metadata();
    assert_eq!(
        meta.len(),
        1,
        "single-component glob workspace must share cargo metadata across all targets: {meta:?}"
    );
}

#[test]
fn own_crate_writes_skip_fg6034_while_shared_crate_writes_name_up_to_three_files() {
    // Part A: each target writes only inside its own crate -> NO FG6034 warning.
    let names = ["a", "b", "c"];
    let config = format!("{ONE_THREAD}{}", targets(&names, DECLARED));
    let workspace = |tests: [&str; 3]| {
        let mut crates = vec![("mathlib", "", PASS_3)];
        crates.extend(std::iter::zip(names, tests).map(|(name, test)| (name, USES_MATHLIB, test)));
        Checkout::new(&config, &crates, |_| {})
    };
    let own_write = r#"#[test]
fn witness() {
    assert_eq!(mathlib::value(), 3);
    std::fs::write("out.txt", "x").unwrap();
}
"#;
    let (doc, exit) = workspace([own_write; 3]).run(&["a", "b", "c", "--why"]);
    assert_eq!(exit, 0, "{doc}");
    assert_no_stale_warning(&doc);

    // Part B: target `a` writes four files into shared `mathlib` -> `b` and `c` get ONE FG6034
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
    let (doc2, exit2) = checkout.run(&["a", "b", "c", "--why"]);
    assert_eq!(exit2, 0, "{doc2}");
    assert_one_stale_warning(&doc2, &["b", "c"]);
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
        cause.contains("run again if you edited them") && cause.contains("[cache] exclude"),
        "FG6034 must include edit/test advice: {cause}"
    );

    // Plain-text mode shows the same file names and advice.
    let (text_exit, out, err) = checkout.run_text(&names);
    assert_eq!(text_exit, 0, "stdout={out}\nstderr={err}");
    let combined = format!("{out}\n{err}");
    assert!(
        combined.contains("mathlib/out1.txt") && combined.contains("[cache] exclude"),
        "plain text FG6034 must show changed files and advice:\nstdout={out}\nstderr={err}"
    );
}
