use super::{Fixture, code, stdout};
use fastgate_passes::{Batch, Found, PROJECT_CAP_BYTES, Store};
use fastgate_tree::{
    Ask, Counts, Coverage, Digest, Label, Lane, PassRecord, Recipe, Root, ShapeBuilder,
};
use std::fs::{self, File};
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn status_adds_both_stores_and_prune_previews_and_applies_a_merge() {
    let f = Fixture::new();
    let old_pass = f.ordinary().join(format!("pass-{}.json", "a".repeat(64)));
    fs::write(&old_pass, b"old result").unwrap();
    let store = fastgate_reuse::open_store(&f.home, &f.project).unwrap();
    let keys: Vec<_> = (0..8).map(|n| publish(&store, n)).collect();
    let tree_bytes = store.bytes().unwrap();
    assert_status(&f, tree_bytes);

    let (preview, out) = f.sample.json(&["cache", "prune"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(preview["projects"]["retention"]["tree_segments_removed"], 8);
    assert_eq!(preview["projects"]["retention"]["tree_segments_written"], 1);
    assert_eq!(store.bytes().unwrap(), tree_bytes);
    assert_eq!(store.segments().unwrap().len(), 8);

    let started = std::time::Instant::now();
    let (applied, out) = f.sample.json(&["cache", "prune", "--apply"]);
    eprintln!(
        "tree: eight segments, {tree_bytes} bytes before, {} bytes after, {:?} CLI prune",
        store.bytes().unwrap(),
        started.elapsed()
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(
        applied["projects"]["retention"],
        preview["projects"]["retention"]
    );
    let compacted = store.segments().unwrap();
    assert_eq!(compacted.len(), 1);
    assert!(
        keys.iter()
            .all(|key| matches!(compacted.pass(key).unwrap(), Found::Pass(_)))
    );
    assert!(old_pass.exists());
}

fn assert_status(f: &Fixture, tree_bytes: u64) {
    let (status, out) = f
        .sample
        .json(&["cache", "status", "--project", "retention"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let row = &status["projects"][0];
    assert_eq!(row["pass_bytes"], 10);
    assert_eq!(row["tree_bytes"], tree_bytes);
    assert_eq!(row["total_pass_bytes"], tree_bytes + 10);
    assert_eq!(row["max_pass_bytes"], PROJECT_CAP_BYTES);
    let text = stdout(&f.sample.run(&["cache", "status"]));
    assert!(text.contains("bytes in results/") && text.contains("bytes in tree/"));
}

#[test]
fn the_results_bytes_leave_only_the_shared_remainder_for_tree_passes() {
    let f = Fixture::new();
    let legacy = f.ordinary().join(format!("pass-{}.json", "a".repeat(64)));
    File::create(&legacy)
        .unwrap()
        .set_len(PROJECT_CAP_BYTES - 2048)
        .unwrap();
    let store = fastgate_reuse::open_store(&f.home, &f.project).unwrap();
    let key = publish(&store, 1);
    let (report, out) = f.sample.json(&["cache", "prune", "--apply"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(report["projects"]["retention"]["passes"], 0);
    assert_eq!(report["projects"]["retention"]["tree_segments_removed"], 1);
    assert!(matches!(
        store.segments().unwrap().pass(&key).unwrap(),
        Found::Miss(_)
    ));
    let (status, _) = f.sample.json(&["cache", "status"]);
    assert!(status["projects"][0]["total_pass_bytes"].as_u64().unwrap() <= PROJECT_CAP_BYTES);
}

#[test]
fn prune_reports_shared_pressure_from_retained_tree_metadata() {
    let f = Fixture::new();
    let legacy = f.ordinary().join(format!("pass-{}.json", "a".repeat(64)));
    File::create(&legacy)
        .unwrap()
        .set_len(PROJECT_CAP_BYTES)
        .unwrap();
    let store = fastgate_reuse::open_store(&f.home, &f.project).unwrap();
    let retained = store.bytes().unwrap();
    assert!(retained > 0);
    assert!(store.segments().unwrap().is_empty());

    for args in [&["cache", "prune"][..], &["cache", "prune", "--apply"][..]] {
        let (report, out) = f.sample.json(args);
        assert_eq!(code(&out), 0, "{}", stdout(&out));
        let row = &report["projects"]["retention"];
        assert_eq!(row["tree_excess_bytes"], retained);
        let text = stdout(&f.sample.run(args));
        assert!(text.contains(&format!("{retained} bytes over the shared pass cap")));
    }
    assert_eq!(fs::metadata(legacy).unwrap().len(), PROJECT_CAP_BYTES);
    assert_eq!(store.bytes().unwrap(), retained);
}

#[test]
fn enabling_a_target_resets_its_tree_key_without_editing_old_passes() {
    let f = Fixture::new();
    let store = fastgate_reuse::open_store(&f.home, &f.project).unwrap();
    let recipe = Recipe::new();
    let key = publish(&store, 7);
    let weak = store.weak_for_target("t", &recipe).unwrap();
    store.quarantine(&weak, "a sampled run disagreed").unwrap();
    let before = store.bytes().unwrap();
    let (report, out) = f.sample.json(&["cache", "enable", "t"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(report["tree_reset"], "t");
    assert_eq!(report["enable"]["state"], "reset");
    assert_ne!(store.weak_for_target("t", &recipe).unwrap(), weak);
    assert_eq!(
        store.weak_for_target("other", &recipe).unwrap(),
        recipe.weak()
    );
    assert!(store.is_quarantined(&weak).unwrap());
    assert_eq!(store.bytes().unwrap(), before);
    assert!(matches!(
        store.segments().unwrap().pass(&key).unwrap(),
        Found::Miss(_)
    ));
}

#[test]
fn inspecting_a_legacy_only_project_never_initializes_a_tree_or_signer() {
    let f = Fixture::new();
    let ordinary = f.ordinary();
    let tree = ordinary.parent().unwrap().with_file_name("tree");
    assert!(f.home.existing_case_keys().unwrap().is_none());
    for command in ["status", "prune"] {
        let (_, out) = f.sample.json(&["cache", command]);
        assert_eq!(code(&out), 0, "{}", stdout(&out));
    }
    assert!(f.home.existing_case_keys().unwrap().is_none());
    assert!(!tree.exists());
}

fn publish(store: &Store, n: u8) -> Digest {
    let weak = Recipe::new().weak();
    let answers = Digest::of(&[n]);
    let label = Label::new(Root::Checkout, b"fastgate.toml").unwrap();
    let mut builder = ShapeBuilder::new();
    builder.ask(&label, Ask::READ).unwrap();
    let shape = builder.finish().unwrap();
    let coverage = Coverage::new();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let key = store.strong_key(&fastgate_tree::pass_digest(&weak, &answers));
    let record = PassRecord {
        key,
        weak,
        answers,
        shape: shape.digest(),
        coverage: coverage.digest(),
        counts: Counts {
            passed: 1,
            ..Counts::default()
        },
        lane: Lane::StrictCertified,
        run: format!("unit-{n}"),
        started_ms: now,
        finished_ms: now,
        version: None,
        producer_checkout: None,
        script_environment: None,
    };
    let mut batch = Batch::new();
    batch.pass(record, &shape, &coverage).unwrap();
    let attempt = store.begin(&weak).unwrap();
    store.publish(&batch, &[&attempt]).unwrap().unwrap();
    attempt.end().unwrap();
    key
}
