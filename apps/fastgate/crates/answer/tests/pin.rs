use crate::common::Tree;
use fastgate_answer::{Refused, Root};
use std::path::Path;

#[test]
fn a_root_path_must_be_canonical() {
    let tree = Tree::new();
    tree.mkdir("a/b");
    for label in ["a/b/..", "a/./b", "a//b", "a/b/"] {
        let path = tree.path(label);
        assert_eq!(Root::pin(&path).err(), Some(Refused::NotALabel), "{label}");
    }
    assert_eq!(Root::pin(Path::new("a")).err(), Some(Refused::NotALabel));
    assert!(Root::pin(&tree.path("a/b")).is_ok());
    assert!(Root::pin(Path::new("/")).is_ok());
}
