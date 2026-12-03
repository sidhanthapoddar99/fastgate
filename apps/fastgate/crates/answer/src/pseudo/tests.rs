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
    let proc = host_pseudo(Path::new("/proc"), Ask::ENTER).unwrap();
    assert_eq!(proc.kind(), Some(Kind::Directory));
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
