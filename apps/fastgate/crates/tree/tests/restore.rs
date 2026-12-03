//! Restoring a fold from saved digests. A fold saved at any moment, from a fresh fold or from one
//! that went through changes, gives the X of a full fold once it is restored and answered again.

use crate::common::{checkout, object, present, shape};
use fastgate_tree::{Answer, Ask, Digest, Facts, Fold, Kind, LabelId, Shape};

const ENOTDIR: i32 = 20;

/// Every digest a fold holds, as a seal would keep them.
pub type Saved = (Vec<Option<(Digest, bool)>>, Vec<Option<Digest>>);

pub fn save(q: &Shape, fold: &Fold) -> Saved {
    let labels = q.labels().map(|id| fold.label_digest(id)).collect();
    (labels, q.nodes().map(|n| fold.node_digest(n)).collect())
}

pub fn restore<'s>(q: &'s Shape, (labels, nodes): Saved) -> Fold<'s> {
    let mut fold = Fold::portable(q);
    for (id, state) in q.labels().zip(labels) {
        let (own, walks) = state.expect("every label was answered");
        fold.restore_label(id, own, walks);
    }
    for (node, digest) in q.nodes().zip(nodes) {
        if let Some(digest) = digest {
            fold.restore_node(node, digest);
        }
    }
    fold
}

fn answer_all(fold: &mut Fold, answers: &[(LabelId, Answer)]) {
    for (id, answer) in answers {
        fold.answer(*id, answer).unwrap();
    }
}

fn full_fold(q: &Shape, answers: &[(LabelId, Answer)]) -> Digest {
    let mut fold = Fold::portable(q);
    answer_all(&mut fold, answers);
    fold.root(&Facts::new()).unwrap()
}

/// What a directory can turn into that the fold does not walk through: gone, unreadable, a file,
/// or a link, as a package manager's reinstall leaves it.
fn not_walked(q: &Shape, id: LabelId) -> [Answer; 4] {
    let ask = q.ask(id);
    [
        Answer::Absent,
        Answer::denied(ENOTDIR).unwrap(),
        Answer::present(object(ask, Kind::Regular, 5)),
        Answer::present(object(ask, Kind::Symlink, 5)),
    ]
}

/// `lib` walks and `m.rs` holds bytes; then `lib` stops walking and `m.rs` is gone, and the fold
/// is saved; then `lib` is a directory again with `m.rs` still gone. The node under `lib` changed
/// while nothing walked into it, so the saved fold must not hold its first digest as current.
#[test]
fn a_fold_saved_while_a_changed_node_was_not_walked_restores_to_a_full_fold() {
    let q = shape(&[(checkout("lib/m.rs"), Ask::READ)]);
    let [root, lib, file] = ["", "lib", "lib/m.rs"].map(|p| q.find(&checkout(p)).unwrap());
    let dir = |id| present(&q, id, 0);
    let t0 = [
        (root, dir(root)),
        (lib, dir(lib)),
        (file, present(&q, file, 0)),
    ];
    let t2 = [(root, dir(root)), (lib, dir(lib)), (file, Answer::Absent)];
    for gone in not_walked(&q, lib) {
        let t1 = [
            (root, dir(root)),
            (lib, gone.clone()),
            (file, Answer::Absent),
        ];
        let mut kept = Fold::portable(&q);
        answer_all(&mut kept, &t0);
        let x0 = kept.root(&Facts::new()).unwrap();
        answer_all(&mut kept, &t1);
        kept.root(&Facts::new()).unwrap();
        let mut restored = restore(&q, save(&q, &kept));
        answer_all(&mut restored, &t2);
        let x2 = restored.root(&Facts::new()).unwrap();
        assert_ne!(x2, x0, "{gone:?}: the X of the bytes m.rs no longer holds");
        assert_eq!(x2, full_fold(&q, &t2), "{gone:?}: restored");
        answer_all(&mut kept, &t2);
        assert_eq!(kept.root(&Facts::new()).unwrap(), x2, "{gone:?}: kept");
    }
}

/// A node a label under it changed has no digest to save until a fold hashes it again.
#[test]
fn a_node_changed_under_a_directory_that_is_not_walked_has_no_digest() {
    let q = shape(&[(checkout("lib/m.rs"), Ask::READ)]);
    let [root, lib, file] = ["", "lib", "lib/m.rs"].map(|p| q.find(&checkout(p)).unwrap());
    let below = q.child(lib).unwrap();
    let mut fold = Fold::portable(&q);
    for id in [root, lib, file] {
        fold.answer(id, &present(&q, id, 0)).unwrap();
    }
    fold.root(&Facts::new()).unwrap();
    assert!(fold.node_digest(below).is_some());
    fold.answer(lib, &Answer::Absent).unwrap();
    fold.answer(file, &Answer::Absent).unwrap();
    fold.root(&Facts::new()).unwrap();
    assert_eq!(
        fold.node_digest(below),
        None,
        "not hashed since m.rs changed"
    );
    fold.answer(lib, &present(&q, lib, 0)).unwrap();
    fold.root(&Facts::new()).unwrap();
    assert!(
        fold.node_digest(below).is_some(),
        "hashed once lib walks again"
    );
}
