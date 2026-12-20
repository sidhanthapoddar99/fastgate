//! Deadlines also apply when processing a listing yields no kept input.

use super::*;
use crate::files::ignored::Observation;
use crate::files::tests::{OnDisk, taken_on_disk};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn expired(check: impl FnOnce(&mut Walk<'_>)) {
    with_walk(Instant::now(), check);
}

fn with_walk(until: Instant, check: impl FnOnce(&mut Walk<'_>)) {
    with_look(until, None, check);
}

/// A walk whose look shares `observed`, as every walk of one moment does.
fn with_look(
    until: Instant,
    observed: Option<Arc<Observation>>,
    check: impl FnOnce(&mut Walk<'_>),
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::files::tests::git(root, &["init", "-q"]);
    let repo = Repo::open(root).unwrap();
    let look = crate::files::scan::look(root, &Default::default(), until);
    let look = crate::files::seen::Look { observed, ..look };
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

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

fn folder_reads() -> usize {
    taken_on_disk()
        .iter()
        .filter(|(what, _)| *what == OnDisk::Folder)
        .count()
}

/// Whether a file of Cargo's is a program only its metadata says, so one that cannot be looked at
/// stops the walk instead of counting as no program.
#[cfg(unix)]
#[test]
fn a_cargo_file_that_cannot_be_looked_at_is_refused() {
    use crate::files::ignored::observed::Folder as Seen;
    let seen = Arc::new(Observation::default());
    with_look(soon(), Some(Arc::clone(&seen)), |walk| {
        let program = walk.look.root.join("profile/app");
        fs::write(&program, "").unwrap();
        let listed = seen.folder(&walk.look.root.join("profile"), soon());
        assert!(matches!(listed, Some(Seen::Listed(..))));
        fs::remove_file(&program).unwrap();
        assert!(
            walk.list("profile", Some(CargoFolder::Profile), None)
                .is_err()
        );
    });
}

#[test]
fn a_folder_the_observation_found_gone_is_not_read_again() {
    with_look(soon(), Some(Arc::default()), |walk| {
        taken_on_disk();
        assert!(walk.list("gone", None, None).is_err());
        assert_eq!(folder_reads(), 1);
    });
}

#[test]
fn package_names_read_on_disk_keep_the_deadline() {
    for observed in [None, Some(Arc::default())] {
        with_look(Instant::now(), observed, |walk| {
            taken_on_disk();
            let names = crate::files::ignored::packages::names(walk.look, "profile");
            assert!(matches!(names, Err(Stop::Late)));
            assert_eq!(folder_reads(), 0);
        });
    }
}
