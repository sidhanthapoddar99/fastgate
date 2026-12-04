use super::{Fixture, claim, portable, unit};
use fastgate_answer::host_pseudo;
use fastgate_reuse::Lookup;
use fastgate_tree::{Answer, Ask, Digest, Facts, Fold, Label, Root, Shape, ShapeBuilder};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;

#[test]
fn a_record_with_old_sysctl_bytes_misses_and_current_bytes_hit() {
    let fixture = Fixture::new();
    let facts = Facts::new();
    let units = [unit("sysctl", &facts)];
    let setting = Label::new(Root::Host, b"proc/sys/vm/overcommit_memory").unwrap();
    let shape = host_shape(&setting, Ask::READ, &[b"proc", b"proc/sys", b"proc/sys/vm"]);

    let changed = answers(&shape, &facts, &setting, true);
    fixture.publish(
        &shape,
        fixture.record_with_answers(&shape, &units[0], portable(), changed),
    );
    assert!(matches!(fixture.validate(&units).units[0], Lookup::Miss(_)));

    let current = answers(&shape, &facts, &setting, false);
    fixture.publish(
        &shape,
        fixture.record_with_answers(&shape, &units[0], portable(), current),
    );
    assert_eq!(
        claim(&fixture.validate(&units).units[0]).record.answers,
        current
    );
}

#[test]
fn a_direct_host_stat_candidate_does_not_hide_a_host_parent_pass() {
    let fixture = Fixture::new();
    let facts = Facts::new();
    let units = [unit("mixed-host", &facts)];
    let setting = Label::new(Root::Host, b"proc/sys/vm/overcommit_memory").unwrap();
    let marked = host_shape(&setting, Ask::READ, &[b"proc", b"proc/sys", b"proc/sys/vm"]);
    let current = answers(&marked, &facts, &setting, false);
    fixture.publish(
        &marked,
        fixture.record_with_answers(&marked, &units[0], portable(), current),
    );
    let directory = Label::new(Root::Host, b"proc/sys/vm").unwrap();
    let stat = host_shape(&directory, Ask::STAT, &[b"proc", b"proc/sys"]);
    fixture.learn(&stat, &units[0].weak);
    assert_eq!(
        claim(&fixture.validate(&units).units[0]).record.shape,
        marked.digest()
    );
}

fn host_shape(leaf: &Label, ask: Ask, parents: &[&[u8]]) -> Shape {
    let mut builder = ShapeBuilder::new();
    builder.ask(leaf, ask).unwrap();
    for parent in parents {
        let label = Label::new(Root::Host, parent).unwrap();
        builder
            .ask(&label, Ask::ENTER | Ask::HOST_PSEUDO_PARENT)
            .unwrap();
    }
    builder.finish().unwrap()
}

fn answers(shape: &Shape, facts: &Facts, setting: &Label, changed: bool) -> Digest {
    let mut fold = Fold::portable(shape);
    for id in shape.labels() {
        let label = shape.label(id);
        let ask = shape.ask(id);
        let path = Path::new("/").join(OsString::from_vec(label.path()));
        let mut answer = if path == Path::new("/") {
            Answer::present(fastgate_tree::Object::new(fastgate_tree::Kind::Directory))
        } else {
            host_pseudo(&path, ask).unwrap().answer(ask).unwrap()
        };
        if changed && &label == setting {
            let Answer::Present(object) = &mut answer else {
                panic!("the sysctl must exist")
            };
            let mut old = object.content.unwrap();
            old.0[0] ^= 1;
            object.content = Some(old);
        }
        fold.answer(id, &answer).unwrap();
    }
    fold.root(facts).unwrap()
}
