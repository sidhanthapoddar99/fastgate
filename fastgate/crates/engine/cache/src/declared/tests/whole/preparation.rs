//! Sharing a preparation needs revision evidence even when the pass key stays identical.

use super::*;

fn proof(checkout: &Checkout) -> Preparation {
    checkout
        .inputs(Sees::Everything, &[])
        .unwrap()
        .preparation()
        .unwrap()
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
    let (paths, removed) = before.changed(after);
    assert_eq!(removed, 0);
    assert!(paths.contains(&PathBuf::from(name)), "{name}: {paths:?}");
}

#[test]
fn worker_details_share_one_budget_across_distinct_snapshots() {
    let c = Checkout::new("");
    let first = proof(&c);
    let mut budget = details_of(&first).len();
    assert!(first.worker_details(&mut budget).is_some());
    c.write("app/src.txt", "changed");
    let second = proof(&c);
    assert_ne!(first.digest(), second.digest());
    assert!(second.worker_details(&mut budget).is_none());
    assert_eq!(budget, 0);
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
        changed(&before, &proof(&c), folder);
    }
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
