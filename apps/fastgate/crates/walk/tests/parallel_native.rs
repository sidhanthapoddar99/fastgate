//! Parallel resolution supplies the same ordered native walk.

use super::walk::fixture;
use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
use fastgate_walk::{Certified, Refusal, Roots, walk, walk_native};
use std::os::unix::fs::symlink;
use std::path::Path;

#[test]
fn the_parallel_native_walk_keeps_the_same_shape_lane_and_observations() {
    let fixture = fixture();
    let root = fixture.path();
    let mut questions = files(root);
    symlink("file-0.ts", root.join("alias.ts")).unwrap();
    questions.push(open(root, 128, "alias.ts", "file-0.ts"));
    let log = QuestionLog::from_parts(root.to_owned(), root.to_owned(), questions, vec![], 0);
    let roots = Roots::new(root).unwrap();
    let check = Certified::default();
    let serial = walk(std::slice::from_ref(&log), &roots, check).unwrap();
    let parallel = walk_native(&[log], &roots, check, None, 4).unwrap();

    assert_eq!(parallel.shape().digest(), serial.shape().digest());
    assert_eq!(parallel.lane(), serial.lane());
    for id in serial.shape().labels() {
        let label = serial.shape().label(id);
        assert_eq!(parallel.seen(&label), serial.seen(&label), "{label}");
    }
}

#[test]
fn an_early_kernel_mismatch_wins_over_a_later_forbidden_name() {
    let fixture = fixture();
    let root = fixture.path();
    let mut questions = files(root);
    questions[12] = open(root, 12, "file-12.ts", "file-13.ts");
    questions.push(open(root, 128, ".env", ".env"));
    let log = QuestionLog::from_parts(root.to_owned(), root.to_owned(), questions, vec![], 0);
    let roots = Roots::new(root).unwrap();
    for threads in [1, 4] {
        let refusal = walk_native(
            std::slice::from_ref(&log),
            &roots,
            Certified::default(),
            None,
            threads,
        )
        .unwrap_err();
        assert!(
            matches!(refusal, Refusal::KernelName { order: 12, .. }),
            "{refusal}"
        );
    }
}

fn files(root: &Path) -> Vec<Question> {
    (0..128)
        .map(|index| {
            let path = format!("file-{index}.ts");
            std::fs::write(root.join(&path), "export {}\n").unwrap();
            open(root, index, &path, &path)
        })
        .collect()
}

fn open(root: &Path, order: usize, path: &str, kernel: &str) -> Question {
    Question {
        order: order as u64,
        pid: 1,
        call: "openat",
        act: Act::Open,
        base: Base::Cwd(root.to_owned()),
        path: path.into(),
        follow: Follow::Follow,
        flags: "O_RDONLY".into(),
        outcome: Outcome::Ok,
        kernel: Some(Kernel::Path(root.join(kernel))),
    }
}
