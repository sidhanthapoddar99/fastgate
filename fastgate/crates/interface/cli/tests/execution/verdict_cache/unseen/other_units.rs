//! The key of a check counts the ignored files of each boundary that its own one uses, as it does
//! those of its own. An edit of such a file selects the check, or a run of what changed would pass
//! over an edit that a plain run finds.

use crate::common::{Sample, commit, document, write};
use serde_json::Value;

const BIG: &str = "a.big";

/// `big` checks the boundary `b` too. That one leaves the folder `left` out, but for one file.
const CONFIG: [(&str, &str); 3] = [
    (
        "boundaries/a.yaml",
        "paths: [a/**]\nuses: [b]\ncustom: { big: { type: test, run: [sh, a/check.sh], reads: [] } }\n",
    ),
    (
        "boundaries/b.yaml",
        "paths: [b/**, '!b/left/**', b/left/in.txt]\n",
    ),
    (".fastignore", "/b/junk/\n"),
];

fn project() -> Sample {
    let sample = Sample::with_config(&CONFIG);
    let dir = sample.dir.path();
    write(
        dir,
        "a/check.sh",
        "! cat b/*.local b/made/* b/left/in* | grep -q bad\n",
    );
    write(dir, "b/b.txt", "good\n");
    write(
        dir,
        ".gitignore",
        "*.local\n/b/left/\n/b/made/\n/b/junk/\ncoverage/\n",
    );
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

/// The checks that `run` started, and its exit.
fn started(sample: &Sample, args: &[&str]) -> (Vec<String>, i32) {
    let command = sample
        .kept_command()
        .args(["run", "--only", "tests", "--json"])
        .args(args)
        .output();
    let (report, exit) = document(&command.expect("the binary runs"));
    let rows = report["targets"].as_array().into_iter().flatten();
    let fresh = rows.filter(|row| row["reused"] != true && row["cache"]["state"] != "reused");
    let name = |row: &Value| row["name"].as_str().map(str::to_owned);
    (fresh.filter_map(name).collect(), exit)
}

/// Else a plain run stays green where a fresh one is red, and nothing finds it later. What that
/// boundary leaves out itself starts nothing here either.
#[test]
fn an_ignored_file_counts_for_each_check_whose_boundary_uses_its_own() {
    let sample = project();
    let edit = |path: &str, text: &str| write(sample.dir.path(), path, text);
    let big = |exit: i32| (vec![BIG.to_owned()], exit);
    assert_eq!(started(&sample, &[]), big(0));
    assert_eq!(started(&sample, &[]), (Vec::new(), 0));
    for (at, path) in ["b/x.local", "b/made/x.txt", "b/left/in.txt"]
        .into_iter()
        .enumerate()
    {
        edit(path, "bad\n");
        assert_eq!(started(&sample, &[]), big(1), "{path}");
        edit(path, &format!("good {at}\n"));
        assert_eq!(started(&sample, &["--changed", "HEAD"]), big(0), "{path}");
    }
    for path in [
        "b/left/x.txt",
        "b/junk/x.txt",
        "b/coverage/x.txt",
        "free.local",
    ] {
        edit(path, "good again\n");
        assert_eq!(started(&sample, &[]), (Vec::new(), 0), "{path}");
    }
}
