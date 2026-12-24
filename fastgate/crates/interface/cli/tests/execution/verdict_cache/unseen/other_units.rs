//! The key of a target counts files that only another unit names: one that it covers, or the
//! `parts` target that runs it. An edit of such a file selects the target wherever the run does not
//! take the other unit, or a run of what changed would pass over an edit that a plain run finds.

use crate::common::{Sample, commit, document, git, write};
use serde_json::Value;

/// `big` covers `small`, and `whole` runs the parts `t` and `u`. `small` and `whole` read a listed
/// file each, and one in the folder `made`, which Git ignores.
const CONFIG: &str = "
[gate]
without = ['lint', 'typecheck']
[boundary.a]
paths = ['a/**']
[boundary.b]
paths = ['b/**']
[boundary.c]
paths = ['c/**']
[target.big]
boundary = 'a'
runner = 'command'
command = ['true', 'big']
[target.small]
boundary = 'b'
runner = 'command'
command = ['true', 'small']
covered-by = ['big']
reads = ['data/small.txt', 'made/small/**']
[target.t]
boundary = 'a'
runner = 'command'
command = ['true', 't']
selection = 'opt-in'
[target.u]
boundary = 'a'
runner = 'command'
command = ['true', 'u']
selection = 'opt-in'
reads = ['c/u.txt']
[target.whole]
boundary = 'c'
runner = 'parts'
parts = ['t', 'u']
reads = ['data/whole.txt', 'made/whole.txt']
";
const COVERED: &str = "covered-by = ['big']\n";
const FILES: [&str; 9] = [
    "a/a.txt",
    "b/b.txt",
    "c/c.txt",
    "c/u.txt",
    "data/small.txt",
    "data/whole.txt",
    "made/small/a.txt",
    "made/whole.txt",
    "free.txt",
];

fn project(config: &str) -> Sample {
    let sample = Sample::new();
    let dir = sample.dir.path();
    crate::common::write_test_project(dir.join("fastgate.toml"), config).expect("written");
    write(dir, ".gitignore", "/made/\n");
    for path in FILES {
        write(dir, path, "one\n");
    }
    commit(dir, "units that name files for others");
    sample
}

/// The config where `small` runs by name alone.
fn opt_in(config: &str) -> String {
    config.replacen(COVERED, &format!("{COVERED}selection = 'opt-in'\n"), 1)
}

fn ask(sample: &Sample, args: &[&str]) -> (Value, i32) {
    let out = sample.kept_command().args(args).arg("--json").output();
    document(&out.expect("the binary runs"))
}

/// The targets and parts that `run` started, and its exit.
fn started(sample: &Sample, args: &[&str]) -> (Vec<String>, i32) {
    let (report, exit) = ask(sample, &[&["run"], args].concat());
    let targets = report["targets"].as_array().into_iter().flatten();
    let rows = targets.flat_map(|target| match target["parts"].as_array() {
        Some(parts) => parts.iter().collect(),
        None => vec![target],
    });
    let fresh = rows.filter(|row| row["reused"] != true && row["cache"]["state"] != "reused");
    let mut names: Vec<_> = fresh
        .filter_map(|row| row["name"].as_str())
        .map(str::to_owned)
        .collect();
    names.sort_unstable();
    (names, exit)
}

fn names(rows: &Value) -> Vec<&str> {
    let rows = rows.as_array().into_iter().flatten();
    rows.filter_map(|row| row["name"].as_str()).collect()
}

/// The gate, a run, a plan and `why` say the same of one edit, with no name typed.
#[test]
fn every_command_selects_what_covers_an_opt_in_unit_for_an_edit_of_that_unit() {
    // No pass of a `parts` target holds its ignored file, so each change set looks that target up.
    let sample = project(&opt_in(CONFIG).replacen(", 'made/whole.txt'", "", 1));
    assert_eq!(started(&sample, &["big"]).1, 0);
    write(sample.dir.path(), "b/b.txt", "two\n");
    for args in [["--changed", "HEAD"], ["--explain", "b/b.txt"]] {
        let (plan, _) = ask(&sample, &[&["plan"][..], &args].concat());
        assert_eq!(names(&plan["targets"]), ["big"], "{plan}");
    }
    let (why, _) = ask(&sample, &["why", "big", "--changed", "HEAD"]);
    let selection = &why["explanation"]["selection"];
    assert_eq!(selection["selected"], true, "{why}");
    let via = &selection["reasons"][0]["via"];
    assert_eq!(*via, serde_json::json!(["small", "big"]), "{why}");
    let (gate, exit) = ask(&sample, &["gate"]);
    let ran = &gate["rungs"][2]["details"]["targets"];
    assert_eq!((exit, names(ran)), (0, vec!["big"]), "{gate}");
    assert_eq!(ran[0]["cache"]["state"], "fresh", "{gate}");
    write(sample.dir.path(), "b/b.txt", "three\n");
    let changed = started(&sample, &["--changed", "HEAD"]);
    assert_eq!(changed, (vec!["big".to_owned()], 0));
}

/// What a run of only what changed starts for the names after each edit. A plain run then finds
/// nothing more to start.
#[test]
fn a_run_by_name_counts_what_a_unit_beside_the_names_reads() {
    let sample = project(CONFIG);
    let dir = sample.dir.path();
    let cases: [(&str, &str, &[&str]); 12] = [
        ("b/b.txt", "big", &["big"]),
        ("data/small.txt", "big", &["big"]),
        ("made/small/new.txt", "big", &["big"]),
        ("c/c.txt", "t", &["t"]),
        ("data/whole.txt", "t", &["t"]),
        ("made/whole.txt", "u", &["u"]),
        ("made/whole.txt", "whole", &["t", "u"]),
        // One part names the file itself, so it counts for that one alone.
        ("c/u.txt", "t", &[]),
        ("c/u.txt", "u", &["u"]),
        ("free.txt", "big", &[]),
        ("a/a.txt", "big", &["big"]),
        ("data/whole.txt", "big", &[]),
    ];
    for (at, (path, name, expected)) in cases.into_iter().enumerate() {
        assert_eq!(started(&sample, &[name]).1, 0);
        write(dir, path, &format!("edit {at}\n"));
        let (ran, _) = started(&sample, &[name, "--changed", "HEAD"]);
        assert_eq!(ran, expected, "{path} for {name}");
        let plain = started(&sample, &[name]);
        assert_eq!(plain, (Vec::new(), 0), "{path} for {name}");
        git(dir, &["commit", "-qam", "edit", "--allow-empty"]);
    }
}

/// An ignored file that a unit names in full is in the pass of the target that covers it, so with
/// no edit nothing is looked up.
#[test]
fn an_unchanged_ignored_file_of_a_covered_unit_starts_no_lookup() {
    let named = CONFIG.replacen("made/small/**", "made/small/a.txt", 1);
    let sample = project(&opt_in(&named));
    assert_eq!(started(&sample, &["big"]).1, 0);
    let changed = ["big", "--changed", "HEAD"];
    assert_eq!(started(&sample, &changed), (Vec::new(), 3));
    write(sample.dir.path(), "made/small/a.txt", "two\n");
    assert_eq!(started(&sample, &changed), (vec!["big".to_owned()], 0));
}

/// `big` runs the check of the boundary `b` too: as the target that covers `other` there, as the
/// part that `other` runs, or because the changes there reach it.
fn beside(way: &str) -> Sample {
    let (big, other) = match way {
        "covered" => (
            "",
            "runner = 'command'\ncommand = ['true']\ncovered-by = ['big']",
        ),
        "parts" => ("selection = 'opt-in'", "runner = 'parts'\nparts = ['big']"),
        _ => (
            "",
            "runner = 'command'\ncommand = ['true']\nreaches = ['big']",
        ),
    };
    let sample = Sample::new();
    let dir = sample.dir.path();
    let config = format!(
        "[boundary.a]\npaths = ['a/**']\n\
         [boundary.b]\npaths = ['b/**']\nignore = ['b/left/**']\ninclude = ['b/left/in.txt']\n\
         [step.gen]\ncommand = ['sh', '-c', 'mkdir -p b/gen && echo good > b/gen/x.txt']\n\
         inputs = ['a/check.sh']\noutputs = ['b/gen']\n\
         [target.big]\nboundary = 'a'\nrunner = 'command'\ncommand = ['sh', 'a/check.sh']\n{big}\n\
         [target.other]\nboundary = 'b'\nneeds = ['gen']\n{other}\n"
    );
    crate::common::write_test_project(dir.join("fastgate.toml"), &config).expect("written");
    write(
        dir,
        "a/check.sh",
        "! cat b/*.local b/made/* b/left/in* | grep -q bad\n",
    );
    write(dir, "b/b.txt", "good\n");
    write(
        dir,
        ".gitignore",
        "*.local\n/b/left/\n/b/made/\n/b/gen/\n/b/junk/\ncoverage/\n",
    );
    write(dir, ".fastignore", "/b/junk/\n");
    commit(dir, "a check over two boundaries");
    let ignored = [
        "b/x.local",
        "b/made/x.txt",
        "b/left/in.txt",
        "b/left/x.txt",
        "b/junk/x.txt",
    ];
    for path in ignored
        .into_iter()
        .chain(["b/coverage/x.txt", "free.local"])
    {
        write(dir, path, "good\n");
    }
    sample
}

/// Else a plain run stays green where a fresh one is red, and nothing finds it later. What the
/// units of that boundary leave out themselves starts nothing here either.
#[test]
fn an_ignored_file_counts_for_each_target_that_its_boundary_leads_to() {
    for way in ["covered", "parts", "reaches"] {
        let sample = beside(way);
        let edit = |path: &str, text: &str| write(sample.dir.path(), path, text);
        assert_eq!(started(&sample, &[]).1, 0, "{way}");
        assert_eq!(started(&sample, &[]), (Vec::new(), 0), "{way}");
        for (at, path) in ["b/x.local", "b/made/x.txt", "b/left/in.txt"]
            .into_iter()
            .enumerate()
        {
            edit(path, "bad\n");
            let (ran, exit) = started(&sample, &[]);
            assert_eq!(
                (ran.contains(&"big".into()), exit),
                (true, 1),
                "{way}: {path}"
            );
            edit(path, &format!("good {at}\n"));
            let (ran, exit) = started(&sample, &["--changed", "HEAD"]);
            assert_eq!(
                (ran.contains(&"big".into()), exit),
                (true, 0),
                "{way}: {path}"
            );
            started(&sample, &[]);
        }
        for path in [
            "b/gen/x.txt",
            "b/gen/new.txt",
            "b/left/x.txt",
            "b/junk/x.txt",
        ] {
            edit(path, "good again\n");
            assert_eq!(started(&sample, &[]), (Vec::new(), 0), "{way}: {path}");
        }
        for path in ["b/coverage/x.txt", "free.local"] {
            edit(path, "good again\n");
            assert_eq!(started(&sample, &[]), (Vec::new(), 0), "{way}: {path}");
        }
    }
}
