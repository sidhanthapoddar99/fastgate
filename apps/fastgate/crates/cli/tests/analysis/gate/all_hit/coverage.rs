use super::{assert_lane, cache, project, run, warm};
use crate::common::{Sample, guard_off};
use fastgate_home::{Home, Located, ProjectId, Source};
use fastgate_passes::{Batch, Checkout, Found, SealRead, Store};
use fastgate_tree::{Coverage, Digest, PassRecord, Shape};
use std::fs;

#[test]
fn an_authenticated_speculative_pass_that_omits_a_changed_source_runs_the_checker_again() {
    if guard_off() {
        return;
    }
    let sample = project(false);
    let root = sample.dir.path();
    fs::write(root.join("app/lint.py"), "lint = 2\n").unwrap();
    fs::write(root.join("app/other.py"), "other = 2\n").unwrap();
    fs::write(root.join("app/a.ts"), "export const value = 2;\n").unwrap();
    let changed = &["--changed"];
    warm(&sample, changed);
    omit_covered_source(&sample);

    let checked = run(&sample, changed, 0);
    assert_lane(&checked, ["passed"; 4]);
    let lint = cache(&checked, 0);
    assert_eq!(lint["decision"], "miss", "{checked}");
    let why = lint["why"].as_str().unwrap();
    assert!(
        why.contains("did not cover the gate's changed sources"),
        "{checked}"
    );
    assert_eq!(
        checked["rungs"][0]["details"]["units"][0]["checked"], 2,
        "{checked}"
    );
}

fn omit_covered_source(sample: &Sample) {
    let home = Home::open(&Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .unwrap();
    let project = ProjectId::from_git_common_dir(&sample.dir.path().join(".git"));
    let open = || {
        fastgate_reuse::open_existing_store(&home, &project)
            .unwrap()
            .unwrap()
    };
    let original = open();
    let checkout = Checkout::of(sample.dir.path()).unwrap();
    let original_passes = sealed_passes(&original, &checkout);
    let mut verdicts: Vec<_> = original_passes
        .iter()
        .map(|(pass, ..)| (pass.version.as_deref(), pass.counts.passed))
        .collect();
    verdicts.sort_unstable();
    assert_eq!(
        verdicts,
        [(None, 1), (Some("0.17.6"), 0), (Some("7.0.2"), 0)]
    );
    original.reset().unwrap();
    let store = open();
    let mut batch = Batch::new();
    let mut attempts = Vec::new();
    for (mut pass, shape, mut coverage) in original_passes {
        if pass.version.as_deref() == Some("0.17.6") {
            pass.run = "pregate-planted-coverage".into();
            coverage = without_other_py(&coverage);
            pass.coverage = coverage.digest();
            pass.counts.checked = 1;
        }
        let weak = pass.weak;
        batch.pass(pass, &shape, &coverage).unwrap();
        attempts.push(store.begin(&weak).unwrap());
    }
    store
        .publish(&batch, &attempts.iter().collect::<Vec<_>>())
        .unwrap()
        .expect("publish the authenticated gate passes");
    for attempt in attempts {
        attempt.end().unwrap();
    }
}

fn sealed_passes(store: &Store, checkout: &Checkout) -> Vec<(PassRecord, Shape, Coverage)> {
    let SealRead::Found(seal) = store.read_seal(checkout).unwrap() else {
        panic!("the warmed gate left no seal");
    };
    let segments = store.segments().unwrap();
    (0..seal.units())
        .map(|index| {
            let key = Digest(seal.unit(index).unwrap().k);
            let Found::Pass(hit) = segments.pass(&key).unwrap() else {
                panic!("the sealed key {key} has no pass");
            };
            let shape = segments.shape(&hit.record.shape).unwrap();
            let coverage = segments.coverage(&hit.record.coverage).unwrap().unwrap();
            (hit.record, shape, coverage)
        })
        .collect()
}

fn without_other_py(original: &Coverage) -> Coverage {
    let mut reduced = Coverage::new();
    for (check, covered) in original.rows() {
        assert_eq!(covered.len(), 2);
        for label in covered {
            if label.path() != b"app/other.py" {
                reduced.cover(check, label.clone()).unwrap();
            }
        }
    }
    reduced
}
