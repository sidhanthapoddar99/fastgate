//! What counts inside a target's boundary where Git ignores it, and which line or read of the
//! config takes a file in or out there.

use super::*;

/// A project whose target `t` has the boundary table `boundary` and the lines `target`, in a
/// checkout that ignores `ignored`. The target `unit` has another boundary and covers nothing.
fn project(boundary: &str, target: &str, ignored: &str) -> Fixture {
    with_unit(boundary, target, "command = ['/bin/true']", ignored)
}

fn with_unit(boundary: &str, target: &str, unit: &str, ignored: &str) -> Fixture {
    let mut fixture = Fixture::new("", "default", None);
    let config = format!(
        "[boundary.cases]\n{boundary}\n[boundary.libraries]\npaths = ['packages/**']\n\
         [target.t]\nboundary = 'cases'\nrunner = 'command'\ncommand = ['/bin/sh', 'test.sh']\n{target}\n\
         [target.unit]\nboundary = 'libraries'\nrunner = 'command'\n{unit}\n"
    );
    fastgate_workspace::config::migrate::write_test_project(&fixture.project.file, config).unwrap();
    fixture.write(".git/info/exclude", ignored);
    let root = fixture.project.root.clone();
    fixture.project = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    fixture
}

const APP: &str = "paths = ['app/**']";

/// Asserts whether an edit of the file at `path` changes the key.
#[track_caller]
fn assert_counts(fixture: &Fixture, path: &str, counts: bool) {
    fixture.write(path, "before");
    assert_eq!(fixture.moves(path, "after"), counts, "{path}");
}

#[test]
fn a_tracked_file_of_an_ignored_build_folder_counts_and_an_output_does_not() {
    let fixture = project(APP, "", "/app/\n");
    let source = "app/source/build/rules.ts";
    fixture.write(source, "before");
    git(&fixture.project.root, &["add", "-f", "--", source]);
    assert_counts(&fixture, "app/generated/build/result.txt", false);
    assert_counts(&fixture, source, true);
}

#[test]
fn what_a_tool_puts_into_an_ignored_folder_counts() {
    let fixture = project(APP, "", "/app/\n");
    for path in [
        "app/.pixi/envs/default/lib/library.py",
        "app/.yarn/cache/pkg.zip",
        "app/.dart_tool/package_config.json",
        "app/.terraform/modules/service/main.tf",
    ] {
        assert_counts(&fixture, path, true);
    }
}

#[test]
fn a_fastignore_line_that_keeps_one_file_of_an_ignored_folder_keeps_none_beside_it() {
    let mut fixture = project(APP, "", "/app/target/\n");
    ignore(&mut fixture, ".fastignore", "!/app/target/stale.rs");
    assert_counts(&fixture, "app/target/stale.rs", true);
    assert_counts(&fixture, "app/target/literal.rs", false);
}

#[test]
fn a_fastignore_line_that_keeps_a_folder_keeps_all_but_what_a_later_line_takes_out() {
    let mut fixture = project(APP, "", "/app/target/\n");
    fixture.write("app/source.rs", "");
    ignore(
        &mut fixture,
        "app/.fastignore",
        "!/target/\n/target/stale.rs",
    );
    assert_counts(&fixture, "app/target/literal.rs", true);
    assert_counts(&fixture, "app/target/stale.rs", false);
}

/// The narrowest boundary and a read that spells its way into the store both refuse.
#[cfg(unix)]
#[test]
fn a_package_that_is_a_link_out_of_the_checkout_gives_no_key() {
    let external = tempfile::tempdir().unwrap();
    fs::write(external.path().join("version.json"), "1").unwrap();
    for (store, target) in [
        ("app/node_modules", ""),
        (
            "runtime/node_modules",
            "reads = ['runtime/node_modules/pkg/*.json']",
        ),
    ] {
        let fixture = project(
            "paths = ['app/*.js']",
            target,
            "/app/node_modules/\n/runtime/\n",
        );
        fixture.keyed().unwrap();
        let store = fixture.project.root.join(store);
        fs::create_dir_all(&store).unwrap();
        std::os::unix::fs::symlink(external.path(), store.join("pkg")).unwrap();
        let why = fixture.keyed().err().unwrap().0;
        assert!(why.contains("node_modules/pkg` is a link to"), "{why}");
        assert!(why.contains("outside the checkout"), "{why}");
    }
}

/// The suite of a target that covers another counts what either of the two reads.
#[test]
fn an_ignored_file_that_a_suite_or_its_covered_target_names_counts() {
    let include = "paths = ['app/**']\ninclude = ['app/build/**']";
    let read = "reads = ['app/build/**']";
    let covered = |lines: &str| format!("command = ['/bin/true']\ncovered-by = ['t']\n{lines}");
    for (boundary, target, unit, counts) in [
        (include, "", covered("cwd = 'app/build/suite'"), true),
        (APP, read, covered("git-ignore = false"), true),
        (APP, "", covered(read), true),
        (APP, "", covered(""), false),
    ] {
        let fixture = with_unit(boundary, target, &unit, "/app/build/\n");
        assert_counts(&fixture, "app/build/suite/test.sh", counts);
    }
}

/// A wide read counts what Git ignores too, but a folder that a tool fills counts by what was
/// installed or built there. Only a read that spells the folder out counts a single file of it.
#[cfg(unix)]
#[test]
fn a_wide_read_opens_no_folder_that_a_tool_fills() {
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("python"), "1").unwrap();
    let rows = |tool: bool, built: bool| {
        [
            ("app/listed.txt", true),
            ("app/local.txt", true),
            ("app/made/deep/x.json", true),
            (
                "app/env/lib/python3.14/site-packages/a-1.0.dist-info/RECORD",
                true,
            ),
            ("app/env/share/tool.json", tool),
            ("app/env/share/other.json", false),
            ("app/built/debug/x.wasm", true),
            ("app/built/debug/x.json", built),
            ("app/built/debug/x.d", false),
        ]
    };
    for (reads, counts) in [
        ("'app/**'", rows(false, false)),
        ("'app/**', 'app/env/share/tool.json'", rows(true, false)),
        ("'app/**', '**/built/*/*.json'", rows(false, true)),
    ] {
        let target = format!("reads = [{reads}]");
        let ignored = "/app/local.txt\n/app/made/\n/app/env/\n/app/built/\n";
        let fixture = project("paths = ['suite/**']", &target, ignored);
        fixture.write("app/env/pyvenv.cfg", "version = 3.14.0\n");
        fixture.write("app/built/.rustc_info.json", "{}");
        let programs = fixture.project.root.join("app/env/bin");
        fs::create_dir(&programs).unwrap();
        std::os::unix::fs::symlink(outside.path().join("python"), programs.join("python")).unwrap();
        for (path, counts) in counts {
            assert_counts(&fixture, path, counts);
        }
    }
}
