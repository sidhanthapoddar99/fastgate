//! Publishing gates compact before the segment count can close admission.

use super::tree_credit::{stored_test, stored_tree};
use super::{
    ALL, Sample, assert_all_hit, cache, cache_files, guard_off, project, run, settle_inputs, warm,
};
use fastgate_passes::{Batch, MAX_SEGMENTS, Store};
use fastgate_tree::{Ask, Digest, Label, Root, ShapeBuilder};
use std::fs;

#[test]
fn a_publishing_gate_compacts_segments_during_the_ordinary_prune_cooldown() {
    if guard_off() {
        return;
    }
    let sample = publishing_fixture();
    let store = stored_tree(&sample).unwrap();
    seed_to(&store, 31);

    publish_gate(&sample, 1);
    let count = segment_count(&store);
    assert!(count < 32, "the publishing gate left {count} segments");

    seed_to(&store, 32);
    let files = cache_files(&sample);
    assert_all_hit(&run(&sample, ALL, 0));
    assert_eq!(
        cache_files(&sample),
        files,
        "the all-hit gate ran maintenance"
    );

    fs::write(sample.dir.path().join("app/other.py"), "other = 2\n").unwrap();
    settle_inputs(&sample, &[]);
    let doc = run(&sample, ALL, 0);
    let lint = cache(&doc, 0);
    assert!(
        lint["why"].as_str().unwrap().contains("pass-stored"),
        "{lint}"
    );
    assert_eq!(cache(&doc, 2)["decision"], "hit", "{doc}");
    assert!(segment_count(&store) < 32);
}

#[test]
fn a_fresh_gate_can_recover_a_full_segment_inventory() {
    if guard_off() {
        return;
    }
    let sample = publishing_fixture();
    let store = stored_tree(&sample).unwrap();
    let prior = stored_test(&sample);
    seed_to(&store, MAX_SEGMENTS);
    edit_verdict(&sample, 1);

    let doc = run(&sample, ALL, 0);
    assert_eq!(cache(&doc, 2)["decision"], "miss", "{doc}");
    assert_eq!(stored_test(&sample).key, prior.key);
    assert!(segment_count(&store) < MAX_SEGMENTS);

    let doc = run(&sample, ALL, 0);
    assert_eq!(cache(&doc, 2)["decision"], "miss", "{doc}");
    assert_ne!(stored_test(&sample).key, prior.key);
}

#[test]
#[ignore = "runs 100 queued publishing gates serially"]
fn a_hundred_publishing_gates_never_reach_the_segment_cap() {
    if guard_off() {
        return;
    }
    let sample = publishing_fixture();
    let store = stored_tree(&sample).unwrap();
    let mut peak = segment_count(&store);
    for round in 1..=100 {
        publish_gate(&sample, round);
        let count = segment_count(&store);
        assert!(count < MAX_SEGMENTS, "gate {round} left {count} segments");
        peak = peak.max(count);
    }
    println!("100 publishing gates, peak settled segments {peak}");
}

fn publishing_fixture() -> Sample {
    let sample = project(false);
    fs::write(
        sample.dir.path().join("verify-suite"),
        "read -r verdict < verdict.txt && case \"$verdict\" in pass*) exit 0;; *) exit 1;; esac",
    )
    .unwrap();
    warm(&sample, ALL);
    sample
}

fn publish_gate(sample: &Sample, round: usize) {
    let prior = stored_test(sample);
    edit_verdict(sample, round);
    let doc = run(sample, ALL, 0);
    let note = cache(&doc, 2);
    assert_eq!(note["decision"], "miss", "gate {round}: {note}");
    assert_ne!(stored_test(sample).key, prior.key, "gate {round}: {note}");
}

fn edit_verdict(sample: &Sample, round: usize) {
    fs::write(
        sample.dir.path().join("verdict.txt"),
        format!("pass {round}\n"),
    )
    .unwrap();
    settle_inputs(sample, &[]);
}

fn segment_count(store: &Store) -> usize {
    fs::read_dir(store.path().join(format!("gen-{}/seg", store.generation())))
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "seg"))
        .count()
}

fn seed_to(store: &Store, target: usize) {
    let mut builder = ShapeBuilder::new();
    let label = Label::new(Root::Checkout, b"extra-candidate.txt").unwrap();
    builder.ask(&label, Ask::READ).unwrap();
    let shape = builder.finish().unwrap();
    for index in segment_count(store)..target {
        let mut batch = Batch::new();
        batch
            .shape(&Digest::of(&index.to_le_bytes()), &shape)
            .unwrap();
        assert!(store.publish(&batch, &[]).unwrap().is_some());
    }
}
