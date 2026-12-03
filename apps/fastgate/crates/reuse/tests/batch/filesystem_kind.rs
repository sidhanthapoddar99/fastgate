use super::{Fixture, claim, portable, shape, unit};
use fastgate_answer::Root as Pinned;
use fastgate_reuse::Lookup;
use fastgate_tree::{Answer, Ask, Digest, Facts, FileSystemKind, Fold, Kind, Object, Shape};
use std::path::Path;

#[test]
fn a_pass_with_a_different_filesystem_type_or_flags_misses() {
    let fixture = Fixture::new();
    let lockfile = Path::new("Cargo.lock");
    fixture.tree.write("Cargo.lock", b"unchanged");
    let root = Pinned::pin(&fixture.tree.root).unwrap();
    let current = root
        .filesystem_kind(lockfile, &root.stat(lockfile).unwrap())
        .unwrap();
    let facts = Facts::new();
    let units = [unit("cargo", &facts)];
    let shape = shape([("Cargo.lock".into(), Ask::FILESYSTEM_KIND)]);
    for stale in [
        FileSystemKind {
            magic: current.magic ^ 1,
            ..current
        },
        FileSystemKind {
            flags: current.flags ^ 1,
            ..current
        },
    ] {
        let x = answers(&shape, &facts, stale);
        fixture.publish(
            &shape,
            fixture.record_with_answers(&shape, &units[0], portable(), x),
        );
        assert!(matches!(fixture.validate(&units).units[0], Lookup::Miss(_)));
    }
    let x = answers(&shape, &facts, current);
    fixture.publish(
        &shape,
        fixture.record_with_answers(&shape, &units[0], portable(), x),
    );
    assert_eq!(claim(&fixture.validate(&units).units[0]).record.answers, x);
}

fn answers(shape: &Shape, facts: &Facts, filesystem_kind: FileSystemKind) -> Digest {
    let mut fold = Fold::portable(shape);
    for id in shape.labels() {
        let answer = if shape.ask(id).contains(Ask::FILESYSTEM_KIND) {
            Object {
                filesystem_kind: Some(filesystem_kind),
                ..Object::new(Kind::Regular)
            }
        } else {
            Object::new(Kind::Directory)
        };
        fold.answer(id, &Answer::present(answer)).unwrap();
    }
    fold.root(facts).unwrap()
}
