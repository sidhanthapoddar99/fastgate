//! A folder that Git ignores and that another command makes beside the check.

use super::builds::{Build, refused};
use super::*;

/// A checkout with ignored folders that are there, and one that is not: `logs`.
fn checkout() -> Build {
    let build = Build::new();
    build.write(".gitignore", "target/\nlogs/\nout/\nlocal.d.ts\n");
    build.write("out/app.d.ts", "");
    build.write("src/local.d.ts", "");
    build.git(&["add", "."]);
    build
}

/// Whether the scan passes when `change` is made during a check that looked before it started.
fn holds(
    build: &Build,
    rules: &str,
    inputs: &[&str],
    change: impl FnOnce(&Build),
) -> io::Result<bool> {
    let tracked = fastgate_workspace::git::run_git(&build.root, &["ls-files"], &[]).unwrap();
    let tracked = String::from_utf8(tracked.stdout).unwrap();
    let tracked: Vec<_> = tracked.lines().map(str::to_owned).collect();
    let left_out = declared(&build.root, &[(".fastignore", rules)]);
    let set = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    let reads = Reads {
        names: set(&["node_modules", "tool.toml", "py.typed"]),
        endings: set(&["rs", "ts", "pyi"]),
    };
    build.holds_with(left_out.standing(&tracked, 2, reads), inputs, change)
}

#[test]
fn an_ignored_folder_that_comes_is_no_change() {
    for came in ["logs/a/run.log", "src/logs/run.log", "src/out/a.js"] {
        let build = checkout();
        let held = holds(&build, "", &["src/lib.rs"], |build| build.write(came, "x"));
        assert!(!held.unwrap(), "{came}");
    }
    let build = checkout();
    build.write(".gitignore", "");
    for came in ["tmp/run.log", "src/run.tmp"] {
        let held = holds(&build, "tmp/\n*.tmp", &[], |build| build.write(came, "x"));
        assert!(!held.unwrap(), "a rule names {came}");
    }
    let build = checkout();
    fs::remove_dir_all(build.root.join("target")).unwrap();
    let first_build = |build: &Build| build.write("target/.rustc_info.json", "{}");
    assert!(!holds(&build, "", &[], first_build).unwrap(), "Cargo's");
}

#[test]
fn what_a_tool_can_have_read_beside_a_folder_that_came_still_stops_the_check() {
    let with_logs = |build: &Build, name: &str| {
        build.write(name, "new");
        build.write("logs/run.log", "x");
        build.write("src/logs/run.log", "x");
    };
    for (name, inputs, names) in [
        ("src/lib.rs", &[][..], "src/lib.rs"),
        ("src/new.rs", &[], "src/new.rs"),
        ("src/local.d.ts", &[], "src/local.d.ts"),
        ("out/app.d.ts", &[], "out/app.d.ts"),
        ("out/b.d.ts", &[], "out"),
        ("logs/a.txt", &["logs/a.txt"], "logs"),
        // The tool looked for the folder, or for a file in it, and found nothing yet.
        ("logs/a.txt", &["logs"], "logs"),
        ("logs/a.txt", &["logs/b.txt"], "logs"),
    ] {
        let build = checkout();
        let held = holds(&build, "", inputs, |build| with_logs(build, name));
        let refused = refused(&build, held);
        assert!(refused.starts_with(names), "{name} {inputs:?}: {refused:?}");
    }
    let build = checkout();
    let kept = |build: &Build| build.write("logs/run.log", "x");
    let held = holds(&build, "!/logs/", &[], kept);
    assert_eq!(refused(&build, held), Path::new(""), "the checkout itself");
}

/// The tool can have looked before it was there, or read it and named it nowhere.
#[test]
fn a_folder_that_came_with_something_for_a_tool_still_stops_the_check() {
    for came in [
        "logs/gen/types.d.ts",
        "logs/stubs/a.pyi",
        "logs/tool.toml",
        "logs/pkg/py.typed",
        "logs/node_modules/a/readme",
        "logs/.env",
        "node_modules/a/readme",
    ] {
        let build = checkout();
        build.write(
            ".gitignore",
            "target/\nlogs/\nout/\nlocal.d.ts\nnode_modules/\n",
        );
        let held = holds(&build, "", &[], |build| build.write(came, "x"));
        refused(&build, held);
    }
    let build = checkout();
    let held = holds(&build, "", &[], |build| {
        build.write("logs/run.log", "x");
        symlink("../src", build.root.join("logs/link")).unwrap();
    });
    refused(&build, held);
    let build = checkout();
    let held = holds(&build, "", &[], |build| {
        for n in 0..=2_000 {
            build.write(&format!("logs/{n}.log"), "x");
        }
    });
    refused(&build, held);
}

/// Nothing but the folder shows that a tool can have missed it.
#[test]
fn a_tracked_file_that_went_still_stops_the_check() {
    let build = checkout();
    build.write("src/part.rs", "");
    build.git(&["add", "."]);
    let held = holds(&build, "", &[], |build| {
        fs::remove_file(build.root.join("src/part.rs")).unwrap();
        build.write("src/logs/run.log", "x");
    });
    assert_eq!(refused(&build, held), Path::new("src"));
}

/// The folder's own times are all that shows it.
#[test]
fn an_ignored_entry_that_went_or_was_made_again_still_stops_the_check() {
    let build = checkout();
    let held = holds(&build, "", &[], |build| {
        fs::remove_file(build.root.join("src/local.d.ts")).unwrap();
        build.write("src/logs/run.log", "x");
    });
    assert_eq!(refused(&build, held), Path::new("src"));

    let build = checkout();
    let held = holds(&build, "", &[], |build| {
        fs::remove_dir_all(build.root.join("out")).unwrap();
        build.write("out/app.d.ts", "");
        build.write("logs/run.log", "x");
    });
    assert!(refused(&build, held).starts_with("out"));

    let build = checkout();
    let held = holds(&build, "", &[], |build| {
        build.write("src/passing.rs", "read by the tool");
        fs::remove_file(build.root.join("src/passing.rs")).unwrap();
    });
    assert_eq!(refused(&build, held), Path::new("src"));
}

/// A package manager can link another version of a file into the place of the first, and the link
/// keeps the old write time of its bytes.
#[test]
fn a_file_linked_into_a_folder_that_grew_still_stops_the_check() {
    let build = checkout();
    let store = tempfile::tempdir_in(build.root.parent().unwrap()).unwrap();
    let other = store.path().join("other.rs");
    fs::write(&other, "another version").unwrap();
    let held = holds(&build, "", &[], |build| {
        let file = build.root.join("src/lib.rs");
        fs::remove_file(&file).unwrap();
        fs::hard_link(&other, &file).unwrap();
        build.write("src/logs/run.log", "x");
    });
    assert_eq!(refused(&build, held), Path::new("src/lib.rs"));
}
