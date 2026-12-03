//! The incremental fold: after any changes it equals a full fold, and it hashes only the path
//! from each changed label to its root.

use crate::common::{Rng, checkout, object, present};
use crate::restore::{restore, save};
use fastgate_tree::{Answer, Ask, Facts, Fold, Kind, Label, LabelId, Root, Shape, ShapeBuilder};
use std::time::Instant;

const EACCES: i32 = 13;

fn random_shape(rng: &mut Rng) -> Shape {
    let roots = [
        Root::Checkout,
        Root::Host,
        Root::tool("bun").unwrap(),
        Root::up(1).unwrap(),
    ];
    let asks = [
        Ask::READ,
        Ask::STAT,
        Ask::EXISTS,
        Ask::EXEC,
        Ask::LINK,
        Ask::LIST,
        Ask::READ | Ask::STAT,
    ];
    let mut builder = ShapeBuilder::new();
    for _ in 0..20 + rng.below(400) {
        let root = roots[rng.below(4) as usize].clone();
        let wide = rng.below(4) == 0;
        let depth = 1 + rng.below(5) as usize;
        let path: Vec<String> = (0..depth)
            .map(|level| match (wide, level) {
                (true, 0) => "wide".to_owned(),
                (true, 1) => format!("w{}", rng.below(150)),
                _ => format!("n{}", rng.below(6)),
            })
            .collect();
        let label = fastgate_tree::Label::new(root, path.join("/").as_bytes()).unwrap();
        builder
            .ask(&label, asks[rng.below(asks.len() as u64) as usize])
            .unwrap();
    }
    builder.finish().unwrap()
}

/// Absent, denied, or present: a directory where the shape walked in (or now a file instead), a
/// link where a link was crossed, a file elsewhere.
fn random_answer(q: &Shape, id: LabelId, rng: &mut Rng) -> Answer {
    let ask = q.ask(id);
    let kind = match (q.child(id).is_some(), ask.contains(Ask::LINK)) {
        (true, _) if rng.below(10) == 0 => Kind::Regular,
        (true, _) => Kind::Directory,
        (false, true) => Kind::Symlink,
        (false, false) => Kind::Regular,
    };
    match rng.below(20) {
        0 => Answer::Absent,
        1 => Answer::denied(EACCES).unwrap(),
        _ => Answer::present(object(ask, kind, rng.below(3))),
    }
}

fn fold_all<'s>(q: &'s Shape, answers: &[Answer]) -> Fold<'s> {
    let mut fold = Fold::portable(q);
    for id in q.labels() {
        fold.answer(id, &answers[id.index()]).unwrap();
    }
    fold.root(&Facts::new()).unwrap();
    fold
}

/// The labels below `dir`.
fn under(q: &Shape, dir: LabelId) -> Vec<LabelId> {
    let top = q.label(dir);
    let below = |l: Label| {
        let names = l.names();
        l.root() == top.root() && names.len() > top.names().len() && names.starts_with(top.names())
    };
    q.labels().filter(|&id| below(q.label(id))).collect()
}

/// `dir` stops being a directory the fold walks into, or becomes one again. On the way out, about
/// half the labels below it change, as a stat pass answers them once a reinstall removed them.
fn toggle(q: &Shape, answers: &mut [Answer], dir: LabelId, rng: &mut Rng) -> Vec<LabelId> {
    let ask = q.ask(dir);
    let walked = matches!(&answers[dir.index()], Answer::Present(o) if o.kind == Kind::Directory);
    if !walked {
        answers[dir.index()] = Answer::present(object(ask, Kind::Directory, rng.below(3)));
        return vec![dir];
    }
    answers[dir.index()] = match rng.below(4) {
        0 => Answer::Absent,
        1 => Answer::denied(EACCES).unwrap(),
        2 => Answer::present(object(ask, Kind::Regular, rng.below(3))),
        _ => Answer::present(object(ask, Kind::Symlink, rng.below(3))),
    };
    let mut changed = vec![dir];
    for id in under(q, dir) {
        if rng.below(2) == 0 {
            answers[id.index()] = random_answer(q, id, rng);
            changed.push(id);
        }
    }
    changed
}

/// One step of changes: a few random answers, and each of `dirs` toggled with even odds.
fn change(q: &Shape, answers: &mut [Answer], dirs: &[LabelId], rng: &mut Rng) -> Vec<LabelId> {
    let mut changed = Vec::new();
    for _ in 0..1 + rng.below(8) {
        let id = q.labels().nth(rng.below(q.label_count() as u64) as usize);
        let id = id.unwrap();
        answers[id.index()] = random_answer(q, id, rng);
        changed.push(id);
    }
    for &dir in dirs {
        if rng.below(2) == 0 {
            changed.extend(toggle(q, answers, dir, rng));
        }
    }
    changed
}

/// Each step saves the kept fold first, the way a seal is rewritten after every run, so later
/// steps save a fold that went through changes, including nodes left unhashed under a directory
/// that stopped walking.
#[test]
fn an_incremental_fold_after_random_changes_equals_a_full_fold() {
    let mut rng = Rng::new(0x7265_7573_6520);
    for round in 0..60 {
        let q = random_shape(&mut rng);
        let dirs: Vec<_> = q.labels().filter(|&id| q.child(id).is_some()).collect();
        let pick = |rng: &mut Rng| dirs[rng.below(dirs.len() as u64) as usize];
        let toggled = [pick(&mut rng), pick(&mut rng), pick(&mut rng)];
        let mut answers: Vec<_> = q
            .labels()
            .map(|id| random_answer(&q, id, &mut rng))
            .collect();
        let mut kept = fold_all(&q, &answers);
        for step in 0..4 {
            let saved = save(&q, &kept);
            for id in change(&q, &mut answers, &toggled, &mut rng) {
                kept.answer(id, &answers[id.index()]).unwrap();
            }
            let full = fold_all(&q, &answers).root(&Facts::new()).unwrap();
            let at = format!("round {round}, step {step}");
            assert_eq!(kept.root(&Facts::new()).unwrap(), full, "{at}: kept");
            let mut restored = restore(&q, saved);
            for id in q.labels() {
                restored.answer(id, &answers[id.index()]).unwrap();
            }
            assert_eq!(
                restored.root(&Facts::new()).unwrap(),
                full,
                "{at}: restored"
            );
            assert_eq!(restored.rehashed(), kept.rehashed(), "{at}: changed paths");
        }
    }
}

/// 20 packages of 10 modules, each with `lib/src` and 10 folders of 10 files: 20,000 files at
/// depth 6, 22,621 labels.
fn twenty_thousand() -> Shape {
    let mut builder = ShapeBuilder::new();
    for p in 0..20 {
        for m in 0..10 {
            for s in 0..10 {
                for f in 0..10 {
                    let path = format!("p{p:02}/m{m}/lib/src/s{s}/f{f}.ts");
                    builder.ask(&checkout(&path), Ask::READ).unwrap();
                }
            }
        }
    }
    builder.finish().unwrap()
}

fn answered(q: &Shape) -> Fold<'_> {
    let mut fold = Fold::portable(q);
    for id in q.labels() {
        fold.answer(id, &present(q, id, 1)).unwrap();
    }
    fold
}

#[test]
fn one_changed_label_rehashes_only_its_path() {
    let q = twenty_thousand();
    assert_eq!(q.label_count(), 22_621);
    let mut fold = answered(&q);
    fold.root(&Facts::new()).unwrap();
    assert_eq!(fold.rehashed(), q.node_count());
    let file = q.find(&checkout("p03/m4/lib/src/s7/f5.ts")).unwrap();
    let edited = Answer::present(object(Ask::READ, Kind::Regular, 99));
    fold.answer(file, &edited).unwrap();
    let x = fold.root(&Facts::new()).unwrap();
    assert_eq!(
        fold.rehashed(),
        6,
        "s7, src, lib, m4, p03 and the checkout's node"
    );
    let mut full = answered(&q);
    full.answer(file, &edited).unwrap();
    assert_eq!(x, full.root(&Facts::new()).unwrap());
    fold.answer(file, &edited).unwrap();
    fold.root(&Facts::new()).unwrap();
    assert_eq!(fold.rehashed(), 0, "an unchanged answer marks nothing");
}

#[test]
#[ignore = "a measurement: run with --release --ignored --nocapture"]
fn measure_a_fold_over_twenty_thousand_labels() {
    let q = twenty_thousand();
    let start = Instant::now();
    let mut fold = answered(&q);
    fold.root(&Facts::new()).unwrap();
    let full = start.elapsed();
    let file = q.find(&checkout("p03/m4/lib/src/s7/f5.ts")).unwrap();
    let mut samples = Vec::new();
    for salt in 0..200 {
        let edited = Answer::present(object(Ask::READ, Kind::Regular, 1000 + salt));
        let start = Instant::now();
        fold.answer(file, &edited).unwrap();
        fold.root(&Facts::new()).unwrap();
        samples.push(start.elapsed());
    }
    samples.sort();
    println!(
        "labels {} nodes {}: full fold {full:?}; one change p50 {:?} p95 {:?} max {:?}",
        q.label_count(),
        q.node_count(),
        samples[100],
        samples[190],
        samples[199]
    );
}
