//! Deadlines also apply when processing a listing yields no kept input.

use super::*;
use std::time::{Duration, Instant};

fn expired(check: impl FnOnce(&mut Walk<'_>)) {
    with_walk(Instant::now(), check);
}

fn with_walk(until: Instant, check: impl FnOnce(&mut Walk<'_>)) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::files::tests::git(root, &["init", "-q"]);
    let repo = Repo::open(root).unwrap();
    let look = crate::files::scan::look(root, &Default::default(), until);
    let wanted = Wanted {
        seen: super::super::Where::All,
        ..Wanted::default()
    };
    let globs = Globs::of(&wanted, None).unwrap();
    let outputs = Outputs::new(root, Path::new(""), &[], &look.exclude, &[]).unwrap();
    let mut walk = Walk::new(&look, (&wanted, &globs, &outputs), &repo);
    fs::create_dir(root.join("profile")).unwrap();
    walk.folders.push(Folder::default());
    check(&mut walk);
}

#[test]
fn the_deadline_applies_before_an_empty_cargo_listing() {
    expired(|walk| {
        assert!(
            walk.list("profile", Some(CargoFolder::Profile), None)
                .is_err()
        );
    });
}

#[test]
fn the_deadline_applies_while_filtering_a_discarded_child() {
    expired(|walk| {
        let child = Child {
            name: "discard.log".into(),
            folder: false,
            folder_link: false,
            link: false,
            program: false,
            size: 0,
        };
        assert!(
            walk.children("profile", Take::Seen, vec![child], &mut Vec::new())
                .is_err()
        );
    });
}

#[test]
fn a_retained_git_root_spends_one_entry() {
    with_walk(Instant::now() + Duration::from_secs(10), |walk| {
        walk.ignored_folder("profile").unwrap();
        assert_eq!(walk.counted, ["profile"]);
        assert_eq!(walk.entries, 1);
    });
}

#[test]
fn a_git_folder_alias_counts_once_even_when_its_directory_also_counts() {
    with_walk(Instant::now() + Duration::from_secs(10), |walk| {
        let root = &walk.look.root;
        fastgate_base::fs::link::symlink(&root.join("profile"), &root.join("alias")).unwrap();
        walk.ignored_folder("alias").unwrap();
        assert_eq!(walk.entries, 1, "the alias and directory are one entry");
        fs::create_dir(root.join("profile/sub")).unwrap();
        fastgate_base::fs::link::symlink(&root.join("profile"), &root.join("second")).unwrap();
        walk.ignored_folder("second").unwrap();
        assert_eq!(walk.entries, 3, "the alias and its child each count");
    });
}

#[test]
fn protected_ignored_walk_limit_omits_the_name_and_exclusion_hint() {
    let error = crate::Unkeyable::from(too_much(
        &Default::default(),
        "cache/.env.hidden",
        "is too large",
    ));
    assert!(error.0.contains("protected"));
    assert!(!error.0.contains("hidden") && !error.0.contains("exclude"));
}
