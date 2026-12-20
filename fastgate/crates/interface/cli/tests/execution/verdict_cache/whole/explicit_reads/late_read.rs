//! A writer creates or replaces the input only after lookup. Two FIFOs
//! keep the temporary bytes in place until the test has read them.

use super::{COMMAND, Project, commit, document, fs};
use crate::execution::verdict_cache::whole::why;
use std::os::unix::fs::symlink;

mod swaps;

enum Before {
    Missing,
    Existing,
    Matched,
    Mixed,
    Empty,
    LinkedFolder,
    LinkedFile,
    ReplacedFolder,
    SwappedAncestor,
}

use Before::*;

fn prepare(p: &Project, before: &Before) {
    p.write(".fastignore", "/out/\n");
    match before {
        Empty => fs::create_dir_all(p.root().join("out/sub")).unwrap(),
        Mixed => {
            p.write(".gitignore", "*.in\n");
            p.write("out/sub/keep", "stable");
        }
        _ => {
            p.write(".gitignore", "/out/\n");
            p.write("out/sub/keep", "stable");
        }
    }
    match before {
        SwappedAncestor => {
            p.write("out/live/sub/optional.in", "old\n");
            p.write("out/next/sub/optional.in", "present\n");
        }
        Matched => p.write("out/sub/another.in", "stable"),
        LinkedFolder => symlink("sub", p.root().join("out/current")).unwrap(),
        Existing | LinkedFile | ReplacedFolder => {
            p.write("out/sub/optional.in", "old\n");
            if matches!(before, LinkedFile) {
                symlink("sub/optional.in", p.root().join("out/current.in")).unwrap();
            }
        }
        _ => {}
    }
}

fn script(before: &Before, remove: bool) -> String {
    let read = match before {
        SwappedAncestor => "out/live/sub/optional.in",
        LinkedFolder => "out/current/optional.in",
        LinkedFile => "out/current.in",
        _ => "out/sub/optional.in",
    };
    // Moving the parent away and back preserves the original file revision.
    let setup = match before {
        SwappedAncestor => "mv out/live out/old && mv out/next out/live",
        ReplacedFolder => {
            "mv out/sub out/saved && mkdir out/sub && echo present > out/sub/optional.in"
        }
        _ => "echo present > out/sub/optional.in",
    };
    let cleanup = match before {
        SwappedAncestor => "mv out/live out/next && mv out/old out/live",
        ReplacedFolder => "mv out/sub 'GIT/temporary' && mv out/saved out/sub",
        Existing | LinkedFile => "echo old > out/sub/optional.in",
        _ if remove => "rm out/sub/optional.in",
        _ => ":",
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

fn late_read(pattern: &str, before: Before, remove: bool) {
    let p = Project::command(&format!("{COMMAND}reads=['{pattern}']\ntimeout='15s'\n"));
    prepare(&p, &before);
    p.write("note", &script(&before, remove));
    let stable = if matches!(before, SwappedAncestor) {
        "out/live/sub/optional.in"
    } else {
        "out/sub/optional.in"
    };
    verify(&p, pattern, stable, remove);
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
        .args(["run", "--json", "t"])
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

// Keep each row independently runnable so a stale hit cannot mask another.
macro_rules! cases {
    ($($name:ident: $pattern:literal, $before:ident, $remove:literal;)*) => {
        $(
            #[test]
            fn $name() {
                late_read($pattern, $before, $remove);
            }
        )*
    };
}

cases! {
    new_literal: "out/sub/optional.in", Missing, false;
    missing_literal: "out/sub/optional.in", Missing, true;
    existing_literal: "out/sub/optional.in", Existing, true;
    replaced_parent: "out/sub/optional.in", ReplacedFolder, true;
    swapped_ancestor: "out/live/sub/optional.in", SwappedAncestor, true;
    direct_folder: "out/sub", Missing, true;
    ancestor_folder: "out", Missing, true;
    new_match: "out/sub/*.in", Missing, false;
    empty_glob: "out/sub/*.in", Missing, true;
    populated_glob: "out/sub/*.in", Matched, true;
    wildcard_folder: "out/*/*.in", Missing, true;
    recursive_glob: "out/**/*.in", Missing, true;
    tracked_sibling: "out/*/*.in", Mixed, true;
    empty_folder: "out/*/*.in", Empty, true;
    folder_link: "out/current", LinkedFolder, true;
    literal_through_link: "out/current/optional.in", LinkedFolder, true;
    glob_through_link: "out/current/*.in", LinkedFolder, true;
    file_link: "out/current.in", LinkedFile, true;
}
