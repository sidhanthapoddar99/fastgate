//! Sharing a preparation needs revision evidence even when the pass key stays identical.

use super::*;

fn proof(checkout: &Checkout) -> Preparation {
    seeing(checkout, Sees::Everything)
}

fn seeing(checkout: &Checkout, sees: Sees) -> Preparation {
    checkout.inputs(sees, &[]).unwrap().preparation().unwrap()
}

fn details_of(proof: &Preparation) -> Vec<u8> {
    let mut remaining = usize::MAX;
    proof.worker_details(&mut remaining).unwrap()
}

fn changed(before: &Preparation, after: &Preparation, name: &str) {
    assert_ne!(before.digest(), after.digest(), "{name}");
    let details = details_of(before);
    assert_eq!(before.worker_changes(&details), (Vec::new(), 0));
    assert_eq!(after.worker_changes(&details), before.changed(after));
    across_the_steps(before, after, name);
}

/// The steps' own check sees `name` move, though the handoff, which holds folders by name, may not.
fn across_the_steps(before: &Preparation, after: &Preparation, name: &str) {
    assert_ne!(before, after, "{name}");
    let (paths, removed) = before.changed(after);
    assert_eq!(removed, 0);
    assert!(paths.contains(&PathBuf::from(name)), "{name}: {paths:?}");
}

#[test]
fn worker_details_share_one_budget_across_distinct_snapshots() {
    let c = Checkout::new("");
    let first = proof(&c);
    let mut budget = details_of(&first).len();
    assert!(first.worker_details(&mut budget).is_ok());
    c.write("app/src.txt", "changed");
    let second = proof(&c);
    assert_ne!(first.digest(), second.digest());
    let refused = second.worker_details(&mut budget).unwrap_err();
    assert!(
        matches!(refused, Unindexed::Spent { left: 0, .. }),
        "{refused:?}"
    );
    assert_eq!(budget, 0);
}

#[test]
fn a_proof_too_large_to_index_names_the_folders_that_hold_its_rows() {
    let mut names: Vec<String> = (0..180_000)
        .map(|n| format!("app/.venv/lib/site-packages/p{}/f{n}", n % 900))
        .collect();
    names.extend((0..40_000).map(|n| format!("web/node_modules/m{}/f{n}", n % 300)));
    names.extend((0..50).map(|n| format!("src/f{n}.rs")));
    let proof = Preparation::of_files(names.iter().map(String::as_str));
    let mut budget = usize::MAX;
    let Err(Unindexed::Large { rows }) = proof.worker_details(&mut budget) else {
        panic!("indexed a proof over the size one index holds");
    };
    assert_eq!(rows, 220_050);
    assert_eq!(budget, usize::MAX, "a refused index spends no budget");
    let largest = proof.largest_folders(3);
    let largest: Vec<_> = largest
        .iter()
        .map(|(f, n)| (f.to_str().unwrap(), *n))
        .collect();
    assert_eq!(
        largest,
        [
            ("app/.venv/lib/site-packages", 180_000),
            ("web/node_modules", 40_000)
        ]
    );
}

#[test]
fn the_largest_folders_are_the_deepest_that_hold_an_eighth_of_the_rows() {
    let mut names: Vec<String> = (0..60).map(|n| format!("a/b/c/d/e/f{n}")).collect();
    names.extend((0..30).map(|n| format!("a/x{n}")));
    names.extend((0..10).map(|n| format!("z{n}/f")));
    let proof = Preparation::of_files(names.iter().map(String::as_str));
    let largest = proof.largest_folders(3);
    let largest: Vec<_> = largest
        .iter()
        .map(|(f, n)| (f.to_str().unwrap(), *n))
        .collect();
    // The count goes four names deep, so `a/b/c/d` is named and `a`, which holds it, is not. No
    // `z<n>` holds an eighth of the rows.
    assert_eq!(largest, [("a/b/c/d", 60)]);
}

#[test]
fn tracked_addable_and_ignored_files_keep_their_revisions() {
    for name in ["app/src.txt", "app/extra.txt", "app/dist/seed"] {
        let c = Checkout::new("");
        c.write(name, "good");
        let before = proof(&c);
        assert_eq!(before, proof(&c));
        fs::rename(c.dir.path().join(name), c.dir.path().join(".git/prior")).unwrap();
        c.write(name, "good");
        changed(&before, &proof(&c), name);
    }
}

#[test]
fn removed_files_are_counted_without_returning_their_names() {
    let c = Checkout::new("");
    c.write("app/dist/seed", "present");
    let before = proof(&c);
    c.remove("app/dist/seed");
    let details = details_of(&before);
    let name = b"app/dist/seed";
    assert!(!details.windows(name.len()).any(|word| word == name));
    let after = proof(&c);
    assert_eq!(after.worker_changes(&details), before.changed(&after));
    let (names, removed) = before.changed(&after);
    assert_eq!(removed, 1);
    assert!(names.is_empty(), "{names:?}");
}

#[cfg(unix)]
#[test]
fn transient_child_moves_its_parent_even_when_git_collapses_it() {
    for folder in ["app", "app/new/empty", "app/dist/empty"] {
        let c = Checkout::new("");
        let at = c.dir.path().join(folder);
        fs::create_dir_all(&at).unwrap();
        fs::File::open(&at)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        let before = proof(&c);
        let child = at.join("seed");
        fs::write(&child, "good").unwrap();
        assert_eq!(fs::read(&child).unwrap(), b"good");
        fs::remove_file(&child).unwrap();
        let after = proof(&c);
        across_the_steps(&before, &after, folder);
        // After the steps ended, a temporary entry can no longer reach their outputs.
        assert_eq!(before.digest(), after.digest(), "{folder}");
    }
}

#[test]
fn a_new_entry_the_pass_does_not_count_moves_its_folder_only_across_the_steps() {
    let c = Checkout::new("");
    let before = seeing(&c, Sees::Folders);
    c.write("app/dist/log", "another target's log");
    let after = seeing(&c, Sees::Folders);
    across_the_steps(&before, &after, "app");
    assert_eq!(before.digest(), after.digest());
    let details = details_of(&before);
    assert_eq!(after.worker_changes(&details), (Vec::new(), 0));
}

#[cfg(unix)]
#[test]
fn an_intermediate_hop_is_checked_even_when_the_content_matches() {
    use std::os::unix::fs::symlink;
    let c = Checkout::new("reads = ['dist/alias/seed']\n");
    c.write("app/dist/actual/seed", "good");
    let root = c.dir.path().join("app/dist");
    symlink("actual", root.join("middle")).unwrap();
    symlink("middle", root.join("alias")).unwrap();
    let before = proof(&c);
    fs::rename(root.join("middle"), c.dir.path().join(".git/prior")).unwrap();
    symlink("actual", root.join("middle")).unwrap();
    changed(&before, &proof(&c), "app/dist/alias/seed");
}

fn installed_packages() -> Checkout {
    let c = Checkout::new("");
    c.write(".gitignore", "/app/node_modules/\n/app/dist/\n");
    for name in ["pkg", "@scope/lib"] {
        c.write(
            &format!("app/node_modules/{name}/package.json"),
            r#"{"version":"1.0.0"}"#,
        );
    }
    c
}

#[test]
fn unchanged_package_directories_are_not_changes_for_either_consumer() {
    let c = installed_packages();
    let narrow = || c.inputs(Sees::Folders, &[]).unwrap().preparation().unwrap();
    let (full_before, narrow_before) = (proof(&c), narrow());
    let (narrow_after, full_after) = (narrow(), proof(&c));
    assert_ne!(full_before.digest(), narrow_before.digest());
    let pairs = [(&full_before, &full_after), (&narrow_before, &narrow_after)];
    assert_eq!(Preparation::changes(pairs), (Vec::new(), 0));
    for (before, after) in pairs {
        assert_eq!(before.digest(), after.digest());
        assert_eq!(after.worker_changes(&details_of(before)), (Vec::new(), 0));
    }
}

#[test]
fn a_worker_reports_only_the_real_change_beside_installed_packages() {
    let c = installed_packages();
    let before = proof(&c);
    c.write("app/src.txt", "changed");
    let after = proof(&c);
    assert_ne!(before.digest(), after.digest());
    let expected = (vec![PathBuf::from("app/src.txt")], 0);
    assert_eq!(before.changed(&after), expected);
    assert_eq!(after.worker_changes(&details_of(&before)), expected);
}

#[test]
fn guard_records_are_private_but_an_adjacent_cargo_program_is_observed() {
    let c = Checkout::new("");
    c.write("app/dist/build/.rustc_info.json", "{}");
    let guard = "app/dist/build/.fastgate-build-guard";
    c.write(&format!("{guard}/u-test.rec"), "old");
    c.write("app/dist/build/debug/tool.wasm", "one");
    let before = proof(&c);
    c.write(&format!("{guard}/u-test.rec"), "new");
    c.write(&format!("{guard}/max-invoked-test.rec"), "new");
    let after = proof(&c);
    assert_eq!(before, after);
    c.write("app/dist/build/debug/tool.wasm", "two");
    changed(&after, &proof(&c), "app/dist/build/debug/tool.wasm");
}
