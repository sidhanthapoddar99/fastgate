//! Which files count in the folders that Git ignores.

use super::ignored::{all, ignored, ignoring};
use super::*;
use crate::files::ignored::Wanted;
use crate::globs::tests::globs;

/// Whether `wanted` sees a change of the file at `path`.
fn sees(fixture: &Fixture, wanted: &Wanted, path: &str) -> bool {
    fixture.write(path, "one");
    let was = ignored(fixture, wanted).files();
    fixture.write(path, "two");
    ignored(fixture, wanted).files() != was
}

#[test]
fn an_ignored_folder_of_any_name_counts_and_a_cache_does_not() {
    let fixture = ignoring("/a/\n/b/\n");
    for path in [
        "a/bin/app",
        "a/__generated__/x.ts",
        "a/testdata/x",
        "a/cmake-build-debug/app",
        "a/data/deep/er/x.json",
        "a/target/classes/App.class",
        "a/vendor/own.c",
    ] {
        assert!(sees(&fixture, &all(), path), "{path}");
    }
    fixture.write(
        "b/tagged/CACHEDIR.TAG",
        "Signature: 8a477f597d28d172789f06886806bc55",
    );
    for path in [
        "a/coverage/index.html",
        "a/x/__pycache__/x.pyc",
        "a/.cache/x",
        "b/.turbo/x",
        "b/tagged/x",
        "a/run.log",
    ] {
        assert!(!sees(&fixture, &all(), path), "{path}");
    }
    let missing = ignored(&fixture, &all()).files();
    fs::remove_dir_all(fixture.root.join("a")).expect("removed");
    assert_ne!(
        ignored(&fixture, &all()).files(),
        missing,
        "a folder that is gone"
    );
}

/// Cargo's folder has only the programs in it that a person starts.
#[cfg(unix)]
#[test]
fn of_cargos_folder_only_the_programs_count() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = ignoring("/target/\n");
    fixture.write("target/.rustc_info.json", "{}");
    let program = |path: &str| {
        fixture.write(path, "");
        let runs = fs::Permissions::from_mode(0o755);
        fs::set_permissions(fixture.root.join(path), runs).expect("a mode");
        sees(&fixture, &all(), path)
    };
    assert!(program("target/debug/app"));
    assert!(program("target/x86_64-unknown-linux-musl/release/app"));
    assert!(!program("target/debug/deps/app-0a1b"));
    assert!(!sees(&fixture, &all(), "target/debug/app.d"));
    let rust = Wanted {
        programs: false,
        ..all()
    };
    assert!(!sees(&fixture, &rust, "target/debug/app"));
}

/// Cargo leaves only its tag there when it compiles in another folder or may keep no note.
#[test]
fn a_program_counts_too_in_a_cargo_folder_that_has_only_the_tag() {
    use fastgate_base::ignored::CARGO_TAG;
    for (tag, seen) in [(CARGO_TAG, true), (&CARGO_TAG[..44], false)] {
        let fixture = ignoring("/target/\n");
        fixture.write("target/CACHEDIR.TAG", tag);
        let program = sees(&fixture, &all(), "target/debug/app.wasm");
        assert_eq!(program, seen, "{tag}");
        assert!(!sees(&fixture, &all(), "target/debug/app.d"), "{tag}");
    }
}

#[test]
fn only_a_glob_that_spells_a_known_folder_out_looks_into_it() {
    let fixture = ignoring("/target/\n/.cache/\n/own/\n");
    fixture.write("target/.rustc_info.json", "{}");
    let reading = |glob: &str| Wanted {
        reads: globs(&[glob]),
        ..Wanted::default()
    };
    for (glob, path, seen) in [
        ("**/*.json", "target/debug/x.json", false),
        ("target/debug/*.json", "target/debug/x.json", true),
        ("target/debug/*.json", "target/debug/x.txt", false),
        (".cache", ".cache/x.json", true),
        ("**/*.json", "own/deep/x.json", true),
        ("**/*.json", "own/deep/x.txt", false),
    ] {
        assert_eq!(sees(&fixture, &reading(glob), path), seen, "{glob} {path}");
    }
}

#[test]
fn an_explicit_read_glob_reaches_only_matching_paths_in_a_project_exclusion() {
    let mut fixture = ignoring("/out/\n");
    fixture.exclude = ["reports".into()].into();
    assert!(!sees(&fixture, &all(), "out/reports/x.json"));
    assert!(sees(&fixture, &all(), "out/x.json"));
    for (reads, seen) in [
        (&["out/reports/*.json"][..], true),
        (&["out/reports/x.json"], true),
        (&["out/reports"], true),
        (&["out/reports/deep/*.json"], false),
        (&["**/reports/x.json"], true),
        (&["**/{reports,logs}/*.json"], true),
        (&["*/reports/**"], true),
        (&["out/{reports/x,other}.json"], true),
        (&["**/{*.json,*.md}"], false),
        (&["out/{rep*,other}/*.json"], false),
        // None of these says that it means the folder that the line leaves out.
        (&["**"], false),
        (&["**/*.json"], false),
        (&["out/**"], false),
        (&["**/other/*.json"], false),
        // A read that names one file there does not open the folder to a wide one.
        (&["**", "out/reports/other.json"], false),
    ] {
        let reading = Wanted {
            reads: globs(reads),
            ..all()
        };
        assert_eq!(
            sees(&fixture, &reading, "out/reports/x.json"),
            seen,
            "{reads:?}"
        );
        let writing = Wanted {
            also: globs(reads),
            ..all()
        };
        assert_eq!(
            sees(&fixture, &writing, "out/reports/x.json"),
            seen,
            "rewrites {reads:?}"
        );
    }
}

/// `/out/logs/*` names no file and all of them, so the folder's own name takes them back.
#[test]
fn a_read_of_a_folder_lifts_a_line_that_leaves_out_all_it_holds() {
    let mut fixture = ignoring("/out/\n");
    fixture.write("out/logs/x.txt", "one");
    fixture.exclude = ["/out/logs/*".into(), "!/out/logs/.keep".into()].into();
    for (glob, seen) in [("**", false), ("out/**", false), ("out/logs/**", true)] {
        let wanted = Wanted {
            reads: globs(&[glob]),
            ..all()
        };
        assert_eq!(sees(&fixture, &wanted, "out/logs/x.txt"), seen, "{glob}");
    }
}

/// A `!` line that ends in a slash holds for a folder alone.
#[test]
fn a_line_that_keeps_a_folder_keeps_an_ignored_one() {
    let mut fixture = ignoring("/vendor/kept/\n");
    fixture.write("vendor/kept/a.in", "one");
    fixture.exclude = ["/vendor/*".into(), "!/vendor/kept/".into()].into();
    assert!(sees(&fixture, &all(), "vendor/kept/a.in"));
}

/// A line may close the files themselves, and an ignored folder may be a link to one elsewhere.
#[test]
fn a_wide_read_lifts_neither_an_excluded_file_nor_an_excluded_link() {
    let mut fixture = ignoring("/out/\n/logs\n");
    fixture.exclude = ["*.log".into(), "/logs/".into()].into();
    let elsewhere = tempfile::tempdir().expect("a folder");
    fs::write(elsewhere.path().join("run.txt"), "one").expect("a log");
    link(elsewhere.path(), fixture.root.join("logs"));
    fixture.write("out/run.log", "one");
    let reading = |glob: &str| Wanted {
        reads: globs(&[glob]),
        ..all()
    };
    assert!(!sees(&fixture, &reading("**"), "out/run.log"));
    assert!(sees(&fixture, &reading("out/run.log"), "out/run.log"));
    let wide = ignored(&fixture, &reading("**"));
    fs::write(elsewhere.path().join("run.txt"), "another").expect("a log");
    assert_eq!(ignored(&fixture, &reading("**")).files(), wide.files());
}

/// Agents keep worktrees inside the checkout. One has its own tests, so it is no input. Another
/// repository's files are.
#[test]
fn a_worktree_of_this_repository_is_skipped_and_another_checkout_is_not() {
    let fixture = ignoring("/.trees/\n");
    git(
        &fixture.root,
        &["worktree", "add", "-q", "--detach", ".trees/one"],
    );
    assert!(!sees(&fixture, &all(), ".trees/one/src/a"));
    assert_eq!(ignored(&fixture, &all()).unwatched, names(&[".trees/one"]));
    let other = Fixture::new(&["src/a"]);
    let at = fixture.root.join(".trees/two");
    let at = at.to_str().expect("a plain path");
    git(&other.root, &["worktree", "add", "-q", "--detach", at]);
    assert!(sees(&fixture, &all(), ".trees/two/src/a"));
    // A folder that only claims to be one.
    let mark = fs::read_to_string(fixture.root.join(".trees/one/.git")).expect("a link");
    fixture.write(".trees/three/.git", &mark);
    assert!(sees(&fixture, &all(), ".trees/three/src/a"));
}

#[test]
fn a_large_ignored_folder_is_read_once() {
    let fixture = ignoring("/data/\n");
    for n in 0..200 {
        fixture.write(&format!("data/{n}"), "x");
    }
    later();
    let was = ignored(&fixture, &all()).files();
    let index = || {
        let files = fs::read_dir(fixture.index()).expect("a folder");
        files.count()
    };
    assert_eq!(index(), 2, "the listed files' and the ignored ones'");
    assert_eq!(ignored(&fixture, &all()).files(), was);
    fixture.swap("data/7", "y");
    assert_ne!(ignored(&fixture, &all()).files(), was);
}

#[test]
fn cargo_platform_and_profile_each_get_one_listing_even_with_a_named_read() {
    let fixture = ignoring("/build/\n");
    fixture.write("build/.rustc_info.json", "{}");
    let platform = "build/x86_64-unknown-linux-musl";
    let profile = format!("{platform}/debug");
    let data = format!("{profile}/settings");
    for folder in [platform, &profile] {
        fixture.write(&format!("{folder}/app.wasm"), "program");
    }
    fixture.write(&data, "first");
    for reads in [vec![], globs(&[&data])] {
        let wanted = Wanted { reads, ..all() };
        IGNORED_LISTS.take();
        ignored(&fixture, &wanted);
        let listed = IGNORED_LISTS.take();
        for folder in [platform, &profile] {
            assert_eq!(
                listed.iter().filter(|name| *name == folder).count(),
                1,
                "{listed:?}"
            );
            let program = format!("{folder}/app.wasm");
            assert!(sees(&fixture, &wanted, &program), "{program}");
        }
        assert_eq!(sees(&fixture, &wanted, &data), !wanted.reads.is_empty());
    }
}

#[test]
fn even_an_unmatched_read_glob_checks_the_expansion_deadline() {
    let fixture = Fixture::new(&["src/main.rs"]);
    let files = fixture.look();
    let entries = files.ignored_entries(until()).unwrap();
    let wanted = Wanted {
        reads: globs(&["**/input.json"]),
        ..Wanted::default()
    };
    assert!(files.ignored(&entries, &wanted, Instant::now()).is_err());
}
