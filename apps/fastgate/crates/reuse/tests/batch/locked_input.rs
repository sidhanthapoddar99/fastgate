use super::{Fixture, Lookup, claim, portable, unit};
use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
use fastgate_tree::{AccessMode, Ask, Facts, Label, Root};
use fastgate_walk::Certified;
use std::path::Path;

#[test]
fn a_locked_input_hits_unchanged_and_misses_after_an_edit() {
    let fixture = Fixture::new();
    fixture.tree.write("Cargo.lock", b"old dependency");
    let root = &fixture.tree.root;
    let path = root.join("Cargo.lock");
    let evidence =
        QuestionLog::from_parts(root.clone(), root.clone(), locked(&path), Vec::new(), 0)
            .with_verified_cargo_calls(vec![(1, 1), (2, 1)]);
    let walked = fastgate_walk::walk(
        &[evidence],
        &fixture.tree.roots,
        Certified {
            portable: true,
            stable_paths: true,
        },
    )
    .unwrap();
    let shape = walked.shape();
    let label = Label::new(Root::Checkout, b"Cargo.lock").unwrap();
    let id = shape.find(&label).unwrap();
    let read_write = AccessMode::from_bits(6).unwrap();
    assert!(shape.ask(id).contains(Ask::READ | Ask::access(read_write)));
    let facts = Facts::new();
    let units = [unit("locked", &facts)];
    fixture.publish(shape, fixture.record(shape, &units[0], portable()));
    claim(&fixture.validate(&units).units[0]);
    fixture.tree.write("Cargo.lock", b"new dependency");
    assert!(matches!(fixture.validate(&units).units[0], Lookup::Miss(_)));
}

fn locked(path: &Path) -> Vec<Question> {
    vec![
        Question {
            order: 1,
            pid: 1,
            call: "openat",
            act: Act::Open,
            base: Base::Root,
            path: path.to_owned(),
            follow: Follow::Follow,
            flags: "O_RDWR|O_CLOEXEC|fastgate:unchanged-cargo-open".into(),
            outcome: Outcome::Ok,
            kernel: Some(Kernel::Path(path.to_owned())),
        },
        Question {
            order: 2,
            pid: 1,
            call: "flock",
            act: Act::Change,
            base: Base::Descriptor(path.to_owned()),
            path: Default::default(),
            follow: Follow::Follow,
            flags: String::new(),
            outcome: Outcome::Ok,
            kernel: None,
        },
    ]
}
