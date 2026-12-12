//! A clean run keeps every pass it proved, with parts and in a serial run too; a workspace with
//! member globs shares its metadata; and the warning about a change during the run comes only to a
//! target whose build may be older than its inputs, and names the files.

use super::{
    LEAF2_ASSERT_3, PASS_3, WARNING_CODE, assert_no_stale_warning, assert_one_stale_warning,
    finish_workspace, run, run_text_in, write_crate,
};
use crate::common::Sample;
use crate::runners::rust_group::{calls, logged, recording, target};
use std::fs;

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
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'a', 'b', 'c']\n",
    )
    .expect("workspace");
    write_crate(root, "mathlib", "", PASS_3);
    for name in ["a", "b", "c"] {
        write_crate(
            root,
            name,
            "[dependencies]\nmathlib = { path = '../mathlib' }\n",
            LEAF2_ASSERT_3,
        );
    }
    finish_workspace(root);

    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["aa", "c", "d", "--why"], &path);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(calls(tools.path()).len(), 1, "{doc}");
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

    let (second, second_exit) = run(&sample, &["aa", "c", "d", "--why"], &path);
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
    let sample = Sample::new();
    let root = sample.dir.path();
    let mut config = "[share]\ncpu = '4'\n".to_owned();
    write_crate(root, "mathlib", "", PASS_3);
    let slow =
        "#[test]\nfn waits() { std::thread::sleep(std::time::Duration::from_millis(600)); }\n";
    for name in ["a", "b", "c", "d"] {
        let (cache, test) = match name {
            "d" => ("cache-inputs = 'declared'\n", LEAF2_ASSERT_3),
            _ => ("", slow),
        };
        config.push_str(&format!(
            "[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\nlib = true\n{cache}"
        ));
        let dependency = "[dependencies]\nmathlib = { path = '../mathlib' }\n";
        write_crate(root, name, dependency, test);
    }
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'a', 'b', 'c', 'd']\n",
    )
    .expect("workspace");
    finish_workspace(root);

    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["a", "b", "c", "d", "--why"], &path);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(calls(tools.path()).len(), 1, "{doc}");
    for name in ["a", "b", "c", "d"] {
        assert_eq!(target(&doc, name)["cases"]["passed"], 1, "{doc}");
    }
    let note = target(&doc, "d")["cache"]["why"].as_str().unwrap_or("");
    assert!(note.contains("a verified pass was stored"), "{doc}");
}

#[test]
fn serial_run_stores_every_cacheable_pass_in_one_run() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let names: Vec<String> = (1..=17).map(|i| format!("t{i:02}")).collect();
    let mut members = vec!["'mathlib'".to_owned()];
    let mut config = "[share]\ncpu = '1'\n[step.prep]\ncommand = ['true']\n".to_owned();
    write_crate(root, "mathlib", "", PASS_3);
    for (idx, name) in names.iter().enumerate() {
        members.push(format!("'{name}'"));
        let needs = if idx < 2 { "needs = ['prep']\n" } else { "" };
        config.push_str(&format!(
            "[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\nlib = true\n\
             {needs}cache-inputs = 'declared'\n"
        ));
        write_crate(
            root,
            name,
            "[dependencies]\nmathlib = { path = '../mathlib' }\n",
            LEAF2_ASSERT_3,
        );
    }
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[workspace]\nresolver = '3'\nmembers = [{}]\n",
            members.join(", ")
        ),
    )
    .expect("workspace");
    finish_workspace(root);

    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let mut args = vec!["--why"];
    args.extend(names.iter().map(String::as_str));

    let (first, exit1) = run(&sample, &args, &path);
    assert_eq!(exit1, 0, "{first}");
    assert!(
        first["diagnostics"]
            .as_array()
            .is_some_and(|list| list.iter().any(|d| d["code"] == "FG6015")),
        "expected serial run diagnostic FG6015: {first}"
    );
    assert_no_stale_warning(&first);
    // One build for the two targets that need the step, one for the rest.
    assert_eq!(calls(tools.path()).len(), 2, "{:?}", calls(tools.path()));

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

    let asked = logged(tools.path(), "metadata").len();
    let (second, exit2) = run(&sample, &args, &path);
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
    let asked = logged(tools.path(), "metadata").len() - asked;
    assert!(
        asked <= ran + 2,
        "{asked} questions, {ran} targets ran: {second}"
    );
}

#[test]
fn a_workspace_with_member_globs_asks_for_its_metadata_once() {
    let config = "
[share]
cpu = '1'
[target.t01]
runner = 'rust'
packages = ['t01']
lib = true
[target.t02]
runner = 'rust'
packages = ['t02']
lib = true
[target.t03]
runner = 'rust'
packages = ['t03']
lib = true
";
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['crates/t[01]*']\nexclude = ['crates/skip*']\n",
    )
    .expect("workspace");
    for name in ["t01", "t02", "t03"] {
        write_crate(root, &format!("crates/{name}"), "", "#[test]\nfn ok() {}\n");
    }
    finish_workspace(root);

    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["t01", "t02", "t03", "--no-cache"], &path);
    assert_eq!(exit, 0, "{doc}");
    let meta = logged(tools.path(), "metadata");
    assert_eq!(
        meta.len(),
        1,
        "single-component glob workspace must share cargo metadata across all targets: {meta:?}"
    );
}

#[test]
fn own_crate_writes_skip_fg6034_while_shared_crate_writes_name_up_to_three_files() {
    // Part A: each target writes only inside its own crate -> NO FG6034 warning.
    let config = "
[share]
cpu = '1'
[target.a]
runner = 'rust'
packages = ['a']
lib = true
cache-inputs = 'declared'
[target.b]
runner = 'rust'
packages = ['b']
lib = true
cache-inputs = 'declared'
[target.c]
runner = 'rust'
packages = ['c']
lib = true
cache-inputs = 'declared'
";
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'a', 'b', 'c']\n",
    )
    .expect("workspace");
    write_crate(root, "mathlib", "", PASS_3);
    let own_write = r#"#[test]
fn witness() {
    assert_eq!(mathlib::value(), 3);
    std::fs::write("out.txt", "x").unwrap();
}
"#;
    for name in ["a", "b", "c"] {
        write_crate(
            root,
            name,
            "[dependencies]\nmathlib = { path = '../mathlib' }\n",
            own_write,
        );
    }
    finish_workspace(root);

    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["a", "b", "c", "--why"], &path);
    assert_eq!(exit, 0, "{doc}");
    assert_no_stale_warning(&doc);

    // Part B: target `a` writes four files into shared `mathlib` -> `b` and `c` get ONE FG6034
    // naming up to three changed files and the actionable advice.
    let sample2 = Sample::new();
    let root2 = sample2.dir.path();
    fs::write(root2.join("fastgate.toml"), config).expect("config");
    fs::write(
        root2.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'a', 'b', 'c']\n",
    )
    .expect("workspace");
    write_crate(root2, "mathlib", "", PASS_3);
    let shared_write = r#"#[test]
fn witness() {
    assert_eq!(mathlib::value(), 3);
    let mathlib = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("mathlib");
    for n in 1..=4 {
        std::fs::write(mathlib.join(format!("out{n}.txt")), "x").unwrap();
    }
}
"#;
    write_crate(
        root2,
        "a",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        shared_write,
    );
    for name in ["b", "c"] {
        write_crate(
            root2,
            name,
            "[dependencies]\nmathlib = { path = '../mathlib' }\n",
            LEAF2_ASSERT_3,
        );
    }
    finish_workspace(root2);

    let tools2 = tempfile::tempdir().expect("tools2");
    let path2 = recording(tools2.path());
    let (doc2, exit2) = run(&sample2, &["a", "b", "c", "--why"], &path2);
    assert_eq!(exit2, 0, "{doc2}");
    assert_one_stale_warning(&doc2, &["b", "c"]);
    let warning = doc2["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == WARNING_CODE)
        .unwrap();
    let cause = warning["cause"].as_str().unwrap_or("");
    for file in ["mathlib/out1.txt", "mathlib/out2.txt", "mathlib/out3.txt"] {
        assert!(
            cause.contains(file),
            "FG6034 must name changed file `{file}`: {warning}"
        );
    }
    assert!(
        !cause.contains("mathlib/out4.txt"),
        "FG6034 must cap named files at three: {warning}"
    );
    assert!(
        cause.contains("run again if you edited them") && cause.contains("[cache] exclude"),
        "FG6034 must include edit/test advice: {warning}"
    );

    // Plain-text mode shows the same file names and advice.
    let (text_exit, out, err) = run_text_in(root2, sample2.home.path(), &["a", "b", "c"], &path2);
    assert_eq!(text_exit, 0, "stdout={out}\nstderr={err}");
    let combined = format!("{out}\n{err}");
    assert!(
        combined.contains("mathlib/out1.txt") && combined.contains("[cache] exclude"),
        "plain text FG6034 must show changed files and advice:\nstdout={out}\nstderr={err}"
    );
}
