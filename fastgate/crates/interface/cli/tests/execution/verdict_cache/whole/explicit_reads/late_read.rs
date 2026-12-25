//! A writer creates the input only after lookup, and may remove it before the end. Two FIFOs
//! keep the temporary bytes in place until the test has read them. The crate that looks at the
//! files holds every other way to declare and to change one.

use super::{CHECK, CUSTOM, Project, commit, document, fs};
use crate::execution::verdict_cache::whole::why;
use std::os::unix::fs::symlink;

fn script(read: &str, remove: bool) -> String {
    let setup = "echo present > out/sub/optional.in";
    let cleanup = if remove {
        "rm out/sub/optional.in"
    } else {
        ":"
    };
    fifo(read, setup, cleanup)
}

fn fifo(read: &str, setup: &str, cleanup: &str) -> String {
    format!(
        r#"set -e
echo run >> 'GIT/ran'
check_input() {{
    test -f {read} && read value < {read} && test "$value" = present
}}
if test ! -e 'GIT/once'; then
    touch 'GIT/once'
    mkfifo 'GIT/ready' 'GIT/read'
    (
        {setup}
        echo ready > 'GIT/ready'
        read ack < 'GIT/read'
        {cleanup}
    ) &
    writer=$!
    read ready < 'GIT/ready'
    check_input
    echo read > 'GIT/read'
    wait "$writer"
else
    check_input
fi
"#
    )
}

/// A project whose command also reads `path`, and which ends soon when it waits for a writer.
fn reading_in_time(path: &str) -> Project {
    let reads = format!("reads: ['{path}']\n    limit: 15s");
    Project::custom(&CUSTOM.replace("reads: []", &reads))
}

fn late_read(pattern: &str, read: &str, remove: bool) {
    let p = reading_in_time(pattern);
    p.write(".fastignore", "/out/\n");
    p.write(".gitignore", "/out/\n");
    p.write("out/sub/keep", "stable");
    symlink("sub", p.root().join("out/current")).unwrap();
    p.write("note", &script(read, remove));
    verify(&p, pattern, "out/sub/optional.in", remove);
}

fn verify(p: &Project, pattern: &str, stable: &str, remove: bool) {
    commit(p.root(), "a declared input changes after lookup");
    let first = p.fresh("the test saw the temporary input");
    if !remove {
        fs::remove_file(p.root().join("out/sub/optional.in")).unwrap();
    }
    let output = p
        .sample
        .kept_command()
        .args(["run", "--json", CHECK])
        .output()
        .unwrap();
    let (next, exit) = document(&output);
    assert_eq!(exit, 1, "{pattern} — {}: {next}", why(&first));
    assert_eq!(p.ran(), 2, "{next}");
    assert!(
        !why(&first).contains("a verified pass was stored"),
        "{first}"
    );
    p.write(stable, "present\n");
    p.fresh_once("the stable input can store and reuse");
}

#[test]
fn a_file_that_a_pattern_finds_only_after_the_lookup_stores_no_pass() {
    late_read("out/sub/*.in", "out/sub/optional.in", false);
}

#[test]
fn a_file_that_is_there_only_while_the_test_runs_stores_no_pass() {
    late_read("out/sub/optional.in", "out/sub/optional.in", true);
}

#[test]
fn a_file_that_a_pattern_finds_through_a_link_only_during_the_run_stores_no_pass() {
    late_read("out/current/*.in", "out/current/optional.in", true);
}

/// The link that the read follows lies in the folder that is swapped, so no file and no folder of
/// the read itself changes.
#[test]
fn a_folder_above_a_link_that_is_swapped_during_the_run_stores_no_pass() {
    let read = "out/current/optional.in";
    let p = reading_in_time(read);
    p.write(".fastignore", "/out/\n");
    p.write(".gitignore", "/out/\n");
    for (tree, value) in [("live", "old\n"), ("next", "present\n")] {
        let hop = p.root().join(format!("out/hops/{tree}/a/b/sub"));
        p.write(&format!("out/values/{tree}/optional.in"), value);
        fs::create_dir_all(&hop).unwrap();
        let values = p.root().join("out/values").join(tree);
        symlink(values, hop.join("current")).unwrap();
    }
    let link = p.root().join("out/current");
    symlink("hops/live/a/b/sub/current", link).unwrap();
    let script = fifo(
        read,
        "mv out/hops/live out/hops/saved && mv out/hops/next out/hops/live",
        "mv out/hops/live out/hops/next && mv out/hops/saved out/hops/live",
    );
    p.write("note", &script);
    verify(&p, read, read, true);
}
