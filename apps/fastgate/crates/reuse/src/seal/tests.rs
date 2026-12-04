use super::*;
use fastgate_answer::Root;
use fastgate_segment::Seal;
use std::path::{Path, PathBuf};

#[test]
fn a_fold_snapshot_round_trips_with_or_without_node_digests() {
    let runtime = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let dir = tempfile::tempdir_in(runtime).unwrap();
    let checkout = Checkout::of(dir.path()).unwrap();
    let root = Root::pin(checkout.path()).unwrap();
    let stamp = root.stat(Path::new("")).unwrap();
    let mut state = BTreeMap::new();
    for nodes in [vec![], vec![Some(Digest::of(b"child")), None]] {
        let weak = Digest::of(&[nodes.len() as u8]);
        state.insert(weak, unit(weak, stamp, nodes));
    }
    let bytes = codec::encode(&checkout, state).unwrap().seal(&[7; 32]);
    let file = Seal::open(bytes, |_| [7; 32]).unwrap();
    let restored = SealState::from_file(Box::new(file));
    let key = Digest::of(&[2]);
    let view = restored.get(&key).unwrap();
    assert_eq!(view.label(0), Some((Digest::of(b"root"), true)));
    assert_eq!(view.label(1), None);
    assert_eq!(view.node(0), Some(Digest::of(b"child")));
    assert_eq!(view.node(1), None);
    assert_eq!(restored.get(&Digest::of(&[0])).unwrap().node_count(), 0);
    let with_nodes = view.to_owned(key).unwrap();
    assert_eq!(with_nodes.nodes, [Some(Digest::of(b"child")), None]);
    assert_eq!(with_nodes.labels[0].as_ref().unwrap().stamp, Some(stamp));
    assert!(with_nodes.labels[0].as_ref().unwrap().walks);
    assert!(with_nodes.labels[1].is_none());
}

fn unit(weak: Digest, stamp: Stamp, nodes: Vec<Option<Digest>>) -> SealedUnit {
    SealedUnit {
        shape: Digest::of(b"shape"),
        projection: Projection::Portable,
        labels: vec![
            Some(SealedLabel {
                own: Digest::of(b"root"),
                walks: true,
                stamp: Some(stamp),
                memo: None,
            }),
            None,
        ],
        nodes,
        weak,
        answers: Digest::of(b"answers"),
        key: Digest::of(b"key"),
        names: vec![b"checkout".to_vec(), b"checkout/gone".to_vec()],
    }
}
