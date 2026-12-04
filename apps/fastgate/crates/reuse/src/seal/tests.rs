use super::*;
use fastgate_answer::Root;
use fastgate_cut::{Asked, CaseId};
use fastgate_home::{Home, Located, Source};
use fastgate_segment::Seal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
    let bytes = codec::encode(&checkout, state, BTreeMap::new(), &TargetRows::new())
        .unwrap()
        .seal(&[7; 32]);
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

#[test]
fn a_test_column_keeps_its_exact_folds_when_an_ordinary_writer_replaces_one() {
    let (_dir, store, checkout) = store_fixture();
    let stamp = Root::pin(checkout.path())
        .unwrap()
        .stat(Path::new(""))
        .unwrap();
    let common = unit(Digest([1; 32]), stamp, vec![]);
    let class = unit(Digest([2; 32]), stamp, vec![]);
    let ids = (common.identity(), class.identity());
    write(&store, &checkout, [common, class], TargetRows::new()).unwrap();
    assert!(CutSeal::read(&store, &checkout).unwrap().is_none());
    let draft = draft(ids);
    write(&store, &checkout, [], BTreeMap::from([(draft.weak, draft)])).unwrap();
    let weak = Digest([3; 32]);
    check_target(&store, &checkout, weak, ids);

    let inserted = unit(Digest([0; 32]), stamp, vec![]);
    let mut changed = unit(ids.1.weak, stamp, vec![]);
    changed.key = Digest::of(b"another answer root");
    let replacement_key = changed.key;
    write(&store, &checkout, [inserted, changed], TargetRows::new()).unwrap();

    check_target(&store, &checkout, weak, ids);
    let current = SealState::read(&store, &checkout).unwrap();
    let saved = current
        .get(&ids.1.weak)
        .unwrap()
        .to_owned(ids.1.weak)
        .unwrap();
    assert_eq!(saved.key, replacement_key);
    assert!(current.get(&Digest([0; 32])).is_some());
    assert!(current.get(&ids.0.weak).is_some());
}

fn store_fixture() -> (tempfile::TempDir, Store, Checkout) {
    let runtime = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let dir = tempfile::tempdir_in(runtime).unwrap();
    let work = dir.path().join("work");
    let tree = dir.path().join("tree");
    std::fs::create_dir(&work).unwrap();
    std::fs::create_dir(&tree).unwrap();
    let checkout = Checkout::of(&work).unwrap();
    let home = Home::open(&Located {
        path: dir.path().join("home"),
        source: Source::Variable,
    })
    .unwrap();
    let signer = crate::TreeSigner::new(home.case_keys().unwrap());
    let store = Store::open_at(&tree, Arc::new(signer)).unwrap();
    (dir, store, checkout)
}

fn draft((common, class): (CutUnit, CutUnit)) -> CutTargetDraft {
    let asked = vec![CutLabel {
        unit: class,
        ordinal: 0,
    }];
    CutTargetDraft {
        weak: Digest([3; 32]),
        common: vec![CutLabel {
            unit: common,
            ordinal: 0,
        }],
        rebuild: Vec::new(),
        cases: vec![
            CutCaseDraft {
                id: CaseId([2; 32]),
                class,
                asked: asked.clone(),
                pass: None,
                cohort: Digest([5; 32]),
            },
            CutCaseDraft {
                id: CaseId([1; 32]),
                class,
                asked,
                pass: Some(7),
                cohort: Digest([4; 32]),
            },
        ],
    }
}

fn check_target(store: &Store, checkout: &Checkout, weak: Digest, ids: (CutUnit, CutUnit)) {
    let seal = CutSeal::read(store, checkout).unwrap().unwrap();
    let target = seal.target(&weak).unwrap().unwrap();
    let index = target.index();
    assert_eq!(index.pass(0), Some(7));
    assert_eq!(index.pass(1), None);
    assert_eq!(target.cohort(0), Some(Digest([4; 32])));
    assert_eq!(target.cohort(1), Some(Digest([5; 32])));
    assert_eq!(target.unit(index.class(0).unwrap()), Some(ids.1));
    let labels = target.labels().collect::<Vec<_>>();
    let [common, extra] = labels[..] else {
        panic!("expected two test posting lists");
    };
    assert_eq!(target.draft().unwrap().common.len(), 1);
    assert!(matches!(index.asked(common), Asked::Every));
    assert_eq!(
        target.label(common),
        Some(CutLabel {
            unit: ids.0,
            ordinal: 0
        })
    );
    assert_eq!(
        target.label(extra),
        Some(CutLabel {
            unit: ids.1,
            ordinal: 0
        })
    );
    let Asked::Cases(cases) = index.asked(extra) else {
        panic!("expected case postings");
    };
    assert_eq!(cases.iter().collect::<Vec<_>>(), [0, 1]);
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
