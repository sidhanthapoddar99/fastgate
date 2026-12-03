use crate::common::Tree;
use fastgate_answer::{Memo, Moment, NoLease};
use std::path::Path;

#[test]
fn an_entry_made_before_the_run_credits_an_equal_stamp_after_it() {
    let tree = Tree::new();
    tree.write("a", b"bytes");
    tree.settle("a");
    let before_read = Moment::now().unwrap();
    let read = tree.root.read(Path::new("a"), &NoLease).unwrap();
    let mut memo = Memo::new();
    memo.record(&read).unwrap();

    let run_start = Moment::now().unwrap();
    let after_run = tree.root.stat(Path::new("a")).unwrap();
    let entry = memo.made_before(&after_run, &run_start).expect("credited");
    assert_eq!(entry.digest(), read.digest());
    assert!(
        memo.made_before(&after_run, &before_read).is_none(),
        "an entry made after the run started credits nothing"
    );
    assert_eq!(memo.len(), 1);
}

#[test]
fn a_file_written_after_its_entry_is_not_credited() {
    let tree = Tree::new();
    tree.write("a", b"bytes");
    tree.settle("a");
    let mut memo = Memo::new();
    memo.record(&tree.root.read(Path::new("a"), &NoLease).unwrap())
        .unwrap();
    let run_start = Moment::now().unwrap();
    tree.write("a", b"other");
    let after_run = tree.root.stat(Path::new("a")).unwrap();
    assert!(memo.made_before(&after_run, &run_start).is_none());
}
