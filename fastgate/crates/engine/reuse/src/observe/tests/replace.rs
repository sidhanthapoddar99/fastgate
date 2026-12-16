//! A read name that no longer holds the file it held at arming. A rename or a link moves the
//! change time of the file it places, so the change time alone catches each case, even when the
//! file placed is older than arming.

use std::fs;

use super::support::{arm, put, quiet, read, root, set, settle};

#[test]
fn read_then_deleted_or_replaced_is_changed() {
    let (_dir, root) = root();
    let (gone, swapped, other) = (root.join("gone"), root.join("swapped"), root.join("other"));
    put(&gone, "g");
    put(&swapped, "s");
    settle(&[&gone, &swapped]);
    let observer = arm(&root);
    read(&gone);
    read(&swapped);
    fs::remove_file(&gone).unwrap();
    put(&other, "s");
    fs::rename(&other, &swapped).unwrap();
    let observed = observer.finish();
    assert_eq!(observed.changed, set(&[&gone, &swapped]));
    assert!(observed.stable.is_empty());
}

#[test]
fn old_file_renamed_over_a_read_file_is_changed() {
    let (_dir, root) = root();
    let (a, b) = (root.join("a"), root.join("b"));
    put(&a, "a");
    put(&b, "b");
    settle(&[&a, &b]);
    let observer = arm(&root);
    read(&a);
    fs::rename(&b, &a).unwrap();
    let observed = observer.finish();
    assert_eq!(observed.changed, set(&[&a]));
    assert!(observed.stable.is_empty());
    quiet(&observed);
}

#[test]
fn old_file_linked_in_place_of_a_read_file_is_changed() {
    let (_dir, root) = root();
    let (a, b) = (root.join("a"), root.join("b"));
    put(&a, "a");
    put(&b, "b");
    settle(&[&a, &b]);
    let observer = arm(&root);
    read(&a);
    fs::remove_file(&a).unwrap();
    fs::hard_link(&b, &a).unwrap();
    let observed = observer.finish();
    assert_eq!(observed.changed, set(&[&a]));
    assert!(observed.stable.is_empty());
    quiet(&observed);
}
