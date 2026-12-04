use super::*;
use fastgate_tree::{Facts, Fold, Label, Root, ShapeBuilder};

#[test]
fn a_host_setting_changes_the_fold_with_the_same_shape_and_metadata() {
    let label = Label::new(Root::Host, b"proc/sys/vm/overcommit_memory").unwrap();
    let mut builder = ShapeBuilder::new();
    builder.ask(&label, Ask::READ).unwrap();
    let shape = builder.finish().unwrap();
    let root = |bytes: &[u8]| {
        let mut fold = Fold::portable(&shape);
        for id in shape.labels() {
            let answer = if shape.label(id) == label {
                HostPseudo::Present {
                    kind: Kind::Regular,
                    meta: Meta {
                        mode: 0o644,
                        uid: 0,
                        gid: 0,
                    },
                    digest: Some(read_digest(bytes).unwrap()),
                }
                .answer(Ask::READ)
                .unwrap()
            } else {
                Answer::present(Object::new(Kind::Directory))
            };
            fold.answer(id, &answer).unwrap();
        }
        fold.root(&Facts::new()).unwrap()
    };
    assert_ne!(root(b"0\n"), root(b"1\n"));
}

#[test]
fn rejects_oversized_contents_instead_of_hashing_a_shared_prefix() {
    let exactly = vec![b'a'; LIMIT as usize];
    let mut excess = exactly.clone();
    excess.push(b'b');
    assert_eq!(
        read_digest(exactly.as_slice()).unwrap(),
        Digest::of(&exactly)
    );
    assert_eq!(read_digest(excess.as_slice()), Err(Refused::PseudoTooLarge));
}

#[test]
fn observes_real_mount_ancestors_and_exact_absence() {
    let parent = Ask::ENTER | Ask::HOST_PSEUDO_PARENT;
    let proc = host_pseudo(Path::new("/proc"), parent).unwrap();
    assert_eq!(proc, HostPseudo::Parent(HostFilesystem::Proc));
    let missing = Path::new("/sys/devices/system/node/node4294967295");
    let answer = host_pseudo(missing, Ask::EXISTS).unwrap();
    assert_eq!(answer.answer(Ask::EXISTS).unwrap(), Answer::Absent);
    assert_eq!(
        HostPseudo::Missing(Errno::ACCESS)
            .answer(Ask::READ)
            .unwrap(),
        Answer::denied(13).unwrap()
    );
    assert!(host_pseudo(Path::new("/proc/self/status"), Ask::READ).is_err());
    assert!(host_pseudo(Path::new("/proc"), Ask::READ).is_err());
}

#[test]
fn a_host_parent_requires_the_right_mount_and_a_directory() {
    let ask = Ask::ENTER | Ask::HOST_PSEUDO_PARENT;
    let vm = Path::new("/proc/sys/vm");
    let sys = Path::new("/sys");
    assert_eq!(
        host_pseudo(vm, ask),
        Ok(HostPseudo::Parent(HostFilesystem::Proc))
    );
    assert_eq!(
        host_pseudo(sys, ask),
        Ok(HostPseudo::Parent(HostFilesystem::Sys))
    );
    let setting = Path::new("/proc/sys/vm/overcommit_memory");
    assert_eq!(
        host_pseudo(setting, ask),
        Ok(HostPseudo::Missing(Errno::NOTDIR))
    );
    assert!(host_pseudo(Path::new("/proc/self"), ask).is_err());
    assert!(host_pseudo(vm, ask | Ask::LIST).is_err());
}

#[test]
fn an_unmarked_enter_cannot_claim_a_host_parent_answer() {
    assert!(host_pseudo(Path::new("/proc/sys/vm"), Ask::ENTER).is_err());
}
