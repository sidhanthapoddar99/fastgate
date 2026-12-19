//! Deadlines also apply when processing a listing yields no kept input.

use super::*;
use std::time::Instant;

fn expired(check: impl FnOnce(&mut Walk<'_>)) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::files::tests::git(root, &["init", "-q"]);
    let repo = Repo::open(root).unwrap();
    let look = crate::files::scan::look(root, &BTreeSet::new(), Instant::now());
    let wanted = Wanted::default();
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
