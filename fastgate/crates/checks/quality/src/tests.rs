use super::*;
use fastgate_base::test_git::{command, git};
use fastgate_workspace::config::test_project;
use std::{fs, path::Path};

const START: i64 = 1_700_000_000_000;
const DAY: i64 = 86_400_000;
const PERIOD: Period = Period {
    since_ms: START,
    until_ms: START + 9 * DAY,
};

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    test_project::write(dir.path(), &[]);
    dir
}

fn put(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn commit(root: &Path, day: i64) {
    git(root, &["add", "-A"]);
    let date = format!("@{} +0000", (START + day * DAY) / 1000);
    let out = command(root)
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .args(["commit", "-qm", "edit"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

fn view(root: &Path) -> Code {
    read(&Repo::open(root).unwrap(), PERIOD).unwrap()
}

#[test]
fn no_commit_and_no_checkout_are_different() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Repo::open(dir.path()).is_err());
    git(dir.path(), &["init", "-q"]);
    assert_eq!(view(dir.path()), Code::default());
}

#[test]
fn current_size_times_changes_breaks_ties_by_path_and_counts_unchanged_lines() {
    let dir = project();
    let root = dir.path();
    put(root, "still.rs", "unchanged\n");
    commit(root, -1);
    put(root, "z.rs", "one\n");
    put(root, "b.rs", "one\ntwo\nthree");
    put(root, "a.rs", "one\ntwo\nthree\n");
    commit(root, 0);
    put(root, "z.rs", "edited");
    commit(root, 1);
    put(root, "z.rs", "edited\nworking tree");
    let code = view(root);
    let paths: Vec<_> = code.places.iter().map(|p| p.path.as_str()).collect();
    assert_eq!(paths, ["z.rs", "a.rs", "b.rs"]);
    assert_eq!((code.code.files, code.code.lines), (4, 9));
    assert_eq!(code.held(1).lines, 2.0 / 9.0);
    assert_eq!(code.held(1).changes, 0.5);
    assert_eq!(code.held(100).changes, 1.0);
}

#[test]
fn a_reused_name_keeps_only_its_new_history_even_after_two_renames() {
    let dir = project();
    let root = dir.path();
    put(root, "a.rs", "first\nsecond\n");
    commit(root, 0);
    fs::rename(root.join("a.rs"), root.join("b.rs")).unwrap();
    commit(root, 1);
    put(root, "a.rs", "new\n");
    commit(root, 2);
    fs::rename(root.join("b.rs"), root.join("c.rs")).unwrap();
    commit(root, 3);
    let code = view(root);
    assert_eq!(code.commits, 2);
    let [old, new] = &code.places[..] else {
        panic!("{code:?}");
    };
    assert_eq!(
        (old.path.as_str(), old.changes, old.grew()),
        ("c.rs", 1, Some(2))
    );
    assert_eq!(
        (new.path.as_str(), new.changes, new.grew()),
        ("a.rs", 1, Some(1))
    );
    assert_eq!(
        (code.code.weeks[1].added, code.code.weeks[1].removed),
        (1, 0)
    );
}

#[test]
fn weeks_end_at_until_and_keep_earlier_edits_under_todays_name() {
    let dir = project();
    let root = dir.path();
    put(root, "first.py", "a\nb\n");
    commit(root, 0);
    put(root, "first.py", "a\n");
    commit(root, 2);
    put(root, "test_one.py", "a\n");
    commit(root, 3);
    fs::rename(root.join("first.py"), root.join("last.py")).unwrap();
    commit(root, 9);
    let code = view(root);
    assert_eq!(code.commits, 3);
    assert_eq!(code.places[0].path, "last.py");
    assert_eq!(code.places[0].weeks, code.code.weeks);
    assert_eq!(code.code.weeks.len(), 2);
    assert_eq!(code.code.weeks[0].start_ms, START);
    assert_eq!(code.code.weeks[1].start_ms, START + 2 * DAY);
    assert_eq!((code.code.grew(), code.code.last_week()), (1, -1));
    assert_eq!((code.tests.grew(), code.tests.weeks[0].grew()), (1, 0));
    let period = Period {
        since_ms: START + 1,
        ..PERIOD
    };
    let narrowed = read(&Repo::open(root).unwrap(), period).unwrap();
    assert_eq!(narrowed.commits, 2);
    assert_eq!(narrowed.code.weeks.len(), 1);
}

#[test]
fn a_huge_period_only_fills_weeks_since_the_first_commit_including_empty_weeks() {
    let dir = project();
    put(dir.path(), "x.rs", "start\n");
    commit(dir.path(), -6);
    let period = Period {
        since_ms: START - i64::from(u32::MAX) * DAY,
        ..PERIOD
    };
    let code = read(&Repo::open(dir.path()).unwrap(), period).unwrap();
    assert_eq!(code.code.weeks.len(), 3);
    assert_eq!(code.tests.weeks.len(), 3);
    assert_eq!(code.places[0].weeks, code.code.weeks);
    assert_eq!(code.code.weeks[1].grew(), 0);
    assert_eq!(code.code.last_week(), 0);
}

#[test]
fn deletion_reduces_growth_without_giving_a_recreated_file_the_old_edits() {
    let dir = project();
    let root = dir.path();
    put(root, "again.rs", "one\ntwo\n");
    put(root, "gone.rs", "three\n");
    commit(root, -1);
    fs::remove_file(root.join("again.rs")).unwrap();
    fs::remove_file(root.join("gone.rs")).unwrap();
    commit(root, 0);
    put(root, "again.rs", "new\n");
    commit(root, 2);
    let code = view(root);
    assert_eq!(code.code.grew(), -2);
    assert_eq!(code.places.len(), 1);
    assert_eq!(code.places[0].changes, 1);
    assert_eq!(code.places[0].grew(), Some(1));
}

#[test]
fn a_literal_subfolder_has_its_own_manifests_and_test_names() {
    let dir = project();
    let root = dir.path().join("a[b]");
    put(dir.path(), "ab/elsewhere.py", "outside\n");
    put(&root, "go.mod", "");
    put(&root, "web/package.json", "{}");
    put(&root, "web/app/Cargo.toml", "");
    put(&root, "web/app/src/one.rs", "one\n");
    for name in [
        "web/x.spec.ts",
        "web/example_spec.ts",
        "web/app/src/tests.rs",
        "web/app/src/name_tests.rs",
        "web/app/examples/demo.rs",
        "lib_test.go",
        "test_one.py",
        "fixtures/setup.cc",
        "a/tests/helper.rs",
        "benches/main.rs",
    ] {
        put(&root, name, "test\n");
    }
    commit(dir.path(), 0);
    let code = view(&root);
    assert_eq!(code.parts, [".", "web", "web/app"]);
    assert_eq!(code.part_of("web/apple/file.ts"), "web");
    assert_eq!(code.part_of("website/file.ts"), ".");
    assert_eq!(code.places[0].part, "web/app");
    assert_eq!(code.places[0].path, "web/app/src/one.rs");
    assert_eq!((code.code.files, code.tests.files), (1, 10));
    assert_eq!((code.code.grew(), code.tests.grew()), (1, 10));
}

#[test]
fn git_attributes_headers_and_vendor_folders_leave_no_changes() {
    let dir = project();
    let root = dir.path();
    put(
        root,
        ".gitattributes",
        "marked/** linguist-generated\n*.gen.ts linguist-vendored=true\n",
    );
    put(root, "marked/file.rs", "ignored\n");
    put(root, "one.gen.ts", "ignored\n");
    put(root, "a/node_modules/x.js", "ignored\n");
    put(root, "vendor/other.go", "ignored\n");
    put(root, "third_party/test_x.py", "ignored\n");
    put(root, "generated.rs", "// license\n// @generated\n");
    put(
        root,
        "api.go",
        "// Code generated by a tool. DO NOT EDIT.\n",
    );
    commit(root, 0);
    put(root, "binary.rs", "x\0y\n");
    commit(root, 1);
    let code = view(root);
    assert_eq!((code.commits, code.code.files, code.tests.files), (0, 0, 0));
    assert_eq!(code.unread, ["binary.rs"]);
    assert!(code.places.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn tabs_spaces_umlauts_and_bad_bytes_keep_their_own_counts() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let dir = project();
    let root = dir.path();
    let odd = "ä b\tc.rs";
    put(root, odd, "a\nb\nc\n");
    let bad = root.join(OsStr::from_bytes(b"\xff.rs"));
    fs::write(&bad, "a\n").unwrap();
    put(root, "�.rs", "two\nlines\n");
    commit(root, 0);
    fs::write(bad, "b\n").unwrap();
    commit(root, 1);
    let code = view(root);
    assert_eq!(code.places.len(), 3);
    assert_eq!(code.places[0].path, odd);
    assert_eq!(code.places[1].path, "\\xff.rs");
    assert_eq!(code.places[1].changes, 2);
    assert_eq!(code.places[2].path, "�.rs");
    assert_eq!(code.places[2].changes, 1);
}

#[test]
fn binary_diffs_count_changes_and_report_the_current_name_once() {
    let dir = project();
    let root = dir.path();
    put(root, ".gitattributes", "*.js binary\n");
    put(root, "old.js", "one\n");
    put(root, "test_a.py", "a\n");
    commit(root, 0);
    put(root, "old.js", "two\n");
    commit(root, 1);
    fs::rename(root.join("old.js"), root.join("new.js")).unwrap();
    commit(root, 9);
    let code = view(root);
    assert_eq!(code.unread, ["new.js"]);
    assert_eq!(code.commits, 2);
    assert_eq!(code.places[0].changes, 2);
    assert!(code.places[0].weeks.is_empty());
    assert_eq!(code.places[0].grew(), None);
    assert_eq!(code.code.grew(), 0);
    assert_eq!(code.tests.grew(), 1);
}

#[test]
fn a_shallow_snapshot_gives_a_date_without_claiming_the_whole_tree_was_added() {
    let dir = project();
    let root = dir.path();
    for day in 0..3 {
        put(root, "one.rs", &"a\n".repeat(day + 1));
        commit(root, day as i64);
    }
    git(
        root,
        &["clone", "-q", "--no-local", "--depth=2", ".", "copy"],
    );
    let code = view(&root.join("copy"));
    assert_eq!(code.history_since_ms, Some(START + DAY));
    assert_eq!(code.commits, 1);
    assert_eq!(code.code.grew(), 1);
}

#[test]
fn pairs_ignore_public_doors_same_packages_and_both_sides_of_a_large_commit() {
    let dir = project();
    let root = dir.path();
    put(root, "a/Cargo.toml", "");
    put(root, "b/Cargo.toml", "");
    for day in 0..9 {
        let text = format!("{day}\n");
        for file in ["a/src/x.rs", "a/src/lib.rs", "b/src/y.rs"] {
            put(root, file, &text);
        }
        if day != 1 {
            put(root, "a/src/few.rs", &text);
        }
        if day == 0 {
            for i in 0..27 {
                put(root, &format!("b/src/extra{i}.rs"), &text);
            }
        }
        commit(root, day);
    }
    let code = view(root);
    assert_eq!(code.commits, 9);
    assert_eq!(code.places[0].changes, 9);
    let [pair] = &code.pairs[..] else {
        panic!("{code:?}");
    };
    assert_eq!(pair.paths, ["a/src/x.rs", "b/src/y.rs"]);
    assert_eq!((pair.together, pair.of()), (8, 8));
}

fn same_in_parts(root: &Path) -> Code {
    let repo = Repo::open(root).unwrap();
    let head = repo.head().unwrap().unwrap();
    let history = |threads| history::in_parts(&repo, &head, PERIOD, threads, 1).unwrap();
    let one = history(1);
    let two = history(2);
    assert_eq!(two, one);
    let report = history::count(files::read(&repo).unwrap(), &two, &repo.prefix, PERIOD).unwrap();
    assert_eq!(report, view(root));
    report
}

fn moved(root: &Path, folder: &Path) {
    put(folder, "old.rs", "first\n");
    commit(root, 0);
    put(folder, "old.rs", "first\nsecond\n");
    commit(root, 1);
    fs::rename(folder.join("old.rs"), folder.join("new.rs")).unwrap();
    commit(root, 2);
    put(folder, "new.rs", "first\nsecond\nthird\n");
    commit(root, 3);
}

#[test]
fn a_rename_in_a_newer_part_carries_edits_from_the_older_part() {
    let dir = project();
    moved(dir.path(), dir.path());
    let code = same_in_parts(dir.path());
    assert_eq!(code.commits, 3);
    assert_eq!(code.places[0].path, "new.rs");
    assert_eq!(code.places[0].changes, 3);
    assert_eq!(code.code.grew(), 3);
}

#[test]
fn each_part_limits_diffs_to_the_project_folder() {
    let dir = project();
    let root = dir.path();
    let folder = root.join("module[1]");
    put(root, "outside.rs", "before\n");
    moved(root, &folder);
    fs::remove_file(root.join("outside.rs")).unwrap();
    put(&folder, "new.rs", "first\n");
    commit(root, 4);
    let code = same_in_parts(&folder);
    assert_eq!(code.commits, 4);
    assert_eq!(code.code.grew(), 1);
    assert_eq!(code.places[0].path, "new.rs");
}

#[test]
fn a_shallow_root_stays_a_snapshot_in_the_last_part() {
    let dir = project();
    let root = dir.path();
    moved(root, root);
    git(
        root,
        &["clone", "-q", "--no-local", "--depth=3", ".", "copy"],
    );
    let code = same_in_parts(&root.join("copy"));
    assert_eq!(code.history_since_ms, Some(START + DAY));
    assert_eq!(code.commits, 1);
    assert_eq!(code.code.grew(), 1);
}
