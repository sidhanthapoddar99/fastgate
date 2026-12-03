use crate::walk::{asked, fixture};
use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
use fastgate_tree::{Ask, Root};
use fastgate_walk::{Certified, Refusal, Roots, Walked, walk};
use std::path::Path;

fn replay(checkout: &Path, path: &Path, magic: u64, flags: u64) -> Result<Walked, Refusal> {
    let question = Question {
        order: 0,
        pid: 1,
        call: "statfs",
        act: Act::FileSystem,
        base: Base::Root,
        path: path.to_owned(),
        follow: Follow::Follow,
        flags: String::new(),
        outcome: Outcome::Ok,
        kernel: Some(Kernel::FileSystem { magic, flags }),
    };
    let log = QuestionLog::from_parts(checkout.into(), checkout.into(), vec![question], vec![], 0);
    walk(&[log], &Roots::new(checkout).unwrap(), Certified::default())
}

#[test]
fn verified_cargo_statfs_records_a_kind_question_on_the_exact_path() {
    let root = fixture();
    let lock = root.path().join("Cargo.lock");
    std::fs::write(&lock, b"lock").unwrap();
    let fs = rustix::fs::statfs(&lock).unwrap();
    let walked = replay(root.path(), &lock, fs.f_type as u64, fs.f_flags as u64).unwrap();
    let id = asked(
        walked.shape(),
        Root::Checkout,
        b"Cargo.lock",
        Ask::FILESYSTEM_KIND,
    );
    assert_eq!(walked.shape().ask(id), Ask::FILESYSTEM_KIND);
}

#[test]
fn cargo_statfs_rejects_a_different_answer_or_a_redirected_path() {
    let root = fixture();
    let lock = root.path().join("Cargo.lock");
    std::fs::write(&lock, b"lock").unwrap();
    let fs = rustix::fs::statfs(&lock).unwrap();
    let (magic, flags) = (fs.f_type as u64, fs.f_flags as u64);
    assert!(replay(root.path(), &lock, magic ^ 1, flags).is_err());
    assert!(replay(root.path(), &lock, magic, flags ^ 1).is_err());
    let alias = root.path().join("alias");
    std::os::unix::fs::symlink("Cargo.lock", &alias).unwrap();
    assert!(replay(root.path(), &alias, magic, flags).is_err());
}
