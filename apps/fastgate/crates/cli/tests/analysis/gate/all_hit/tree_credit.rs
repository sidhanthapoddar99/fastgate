//! Gate supervisor credit and sampling for recorded test targets.

use super::{
    ALL, Sample, assert_all_hit, assert_lane, cache, cache_files, guard_off, project, queue_logs,
    queue_sequence, run, run_env, settle_inputs, warm,
};
use crate::common::warm::until_hit;
use fastgate_home::{Home, Located, ProjectId, Source};
use fastgate_passes::{Checkout, Found, SealRead, Store};
use fastgate_tree::{Digest, PassRecord};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::DirBuilderExt;

#[test]
fn revisiting_a_test_input_credits_the_original_tree_pass_before_admission() {
    if guard_off() {
        return;
    }
    let s = project(false);
    let root = s.dir.path();
    fs::write(
        root.join("verify-suite"),
        "read -r verdict < verdict.txt && { test \"$verdict\" = A || test \"$verdict\" = B; }",
    )
    .unwrap();
    let input = root.join("verdict.txt");
    fs::write(&input, "A\n").unwrap();
    warm(&s, ALL);
    let a = stored_test(&s);

    fs::write(&input, "B\n").unwrap();
    settle_inputs(&s, &[]);
    let changed = run(&s, ALL, 0);
    assert_eq!(cache(&changed, 2)["decision"], "miss", "{changed}");
    warm(&s, ALL);
    let b = stored_test(&s);
    assert_eq!(a.weak, b.weak);
    assert_ne!(a.key, b.key);

    fs::write(input, "A\n").unwrap();
    settle_inputs(&s, &[]);
    let hit = gate_without_admission(&s, &[]);
    assert!(test_reason(&hit).contains(&a.run), "{hit}");
    assert!(!test_reason(&hit).contains(&b.run), "{hit}");
}

#[test]
fn the_supervisor_credits_both_cases_of_a_recorded_junit_target() {
    if guard_off() {
        return;
    }
    let s = project(false);
    // Keep the report directory outside the private queue selector's textual prefix.
    let runtime = s.home.path().join("scratch-runtime");
    fs::DirBuilder::new().mode(0o700).create(&runtime).unwrap();
    let env = [("FG_TEST_RUNTIME", runtime.to_str().unwrap())];
    let config = s.dir.path().join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        text.replace("[target.app-tests]", "[target.app-tests]\njunit = true"),
    )
    .unwrap();
    fs::write(
        s.dir.path().join("verify-suite"),
        r#"
read -r verdict < verdict.txt && [ "$verdict" = pass ] || exit 1
{
    printf '%s' '<testsuite tests="2">'
    for name in first second; do
        printf '<testcase name="%s" time="0.01"><properties><property name="fastgate.retries" value="0"/></properties></testcase>' "$name"
    done
    printf '%s\n' '</testsuite>'
} > "$FASTGATE_JUNIT"
"#,
    )
    .unwrap();
    until_hit(
        &s,
        &[],
        || run_env(&s, ALL, 0, &env),
        |doc| (0..3).all(|rung| cache(doc, rung)["decision"] == "hit"),
    );
    let pass = stored_test(&s);
    assert_eq!(pass.counts.passed, 2);
    let hit = gate_without_admission(&s, &env);
    assert_eq!(hit["rungs"][2]["details"]["cases"]["passed"], 2, "{hit}");
    assert!(test_reason(&hit).contains(&pass.run), "{hit}");
}

#[test]
fn the_gate_credits_the_current_file_inventory_without_a_test_grant() {
    if guard_off() {
        return;
    }
    let sample = project(false);
    let root = sample.dir.path();
    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap();
    let whole = r#"command = ["/bin/sh", "./verify-suite"]"#;
    assert!(text.contains(whole));
    fs::write(config, text.replace(whole,
        r#"per-file = { files = ["*.spec"], command = ["/bin/sh", "./verify-suite", "{file}"] }"#,
    )).unwrap();
    fs::write(
        root.join("verify-suite"),
        "read -r verdict < \"$1\" && [ \"$verdict\" = pass ]\n",
    )
    .unwrap();
    for name in ["a.spec", "b.spec", "c.spec"] {
        fs::write(root.join(name), "pass\n").unwrap();
    }
    crate::common::git(root, &["add", "-A"]);
    warm(&sample, ALL);
    let gate = gate_without_admission(&sample, &[]);
    assert_eq!(gate["rungs"][2]["details"]["cases"]["passed"], 3, "{gate}");
    let lane = cache(&gate, 2)["lane_detail"].as_str().unwrap();
    assert!(
        lane.starts_with("operational: ") || lane.starts_with("strict, "),
        "{gate}"
    );
}

#[test]
fn a_sampled_gate_retires_one_attempt_under_the_credited_test_recipe() {
    if guard_off() {
        return;
    }
    let s = project(false);
    let env = [("FASTGATE_CACHE_SAMPLE_BPS", "10000")];
    let gate = || run_env(&s, ALL, 0, &env);
    until_hit(&s, &[], gate, |doc| {
        (0..2).all(|rung| {
            cache(doc, rung)["why"].as_str().is_some_and(|why| {
                why.contains(". pass-stored: ") || why.starts_with("sampled native tree pass from ")
            })
        }) && stored_tree(&s).is_some_and(|store| test_pass(&s, &store).is_some())
    });
    let store = stored_tree(&s).unwrap();
    let pass = test_pass(&s, &store).unwrap();
    let prior = store.attempts(&pass.weak).unwrap();
    let sampled = gate();
    assert_lane(&sampled, ["passed"; 4]);
    assert_eq!(cache(&sampled, 2)["decision"], "miss", "{sampled}");
    let reason = test_reason(&sampled);
    assert!(
        reason.contains("sampled") && reason.contains(&pass.run),
        "{sampled}"
    );
    let after = store.attempts(&pass.weak).unwrap();
    assert_eq!(after.begun(), prior.begun() + 1, "{sampled}");
    assert!(after.is_resolved(), "{sampled}");
}

fn gate_without_admission(s: &Sample, env: &[(&str, &str)]) -> Value {
    let logs = queue_logs(s);
    let sequence = queue_sequence(s);
    let files = cache_files(s);
    let hit = run_env(s, ALL, 0, env);
    assert_all_hit(&hit);
    assert!(hit["lease"].is_null(), "{hit}");
    assert_eq!(queue_sequence(s), sequence);
    assert_eq!(queue_logs(s), logs);
    assert_eq!(cache_files(s), files);
    hit
}

fn test_reason(doc: &Value) -> &str {
    cache(doc, 2)["why"].as_str().unwrap()
}

pub(super) fn stored_test(s: &Sample) -> PassRecord {
    let store = stored_tree(s).expect("a warmed gate has a pass tree");
    test_pass(s, &store).expect("the seal names an authenticated test pass")
}

pub(super) fn stored_tree(s: &Sample) -> Option<Store> {
    let home = Home::open(&Located {
        path: s.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .unwrap();
    let project = ProjectId::from_git_common_dir(&s.dir.path().join(".git"));
    fastgate_reuse::open_existing_store(&home, &project).unwrap()
}

fn test_pass(s: &Sample, store: &Store) -> Option<PassRecord> {
    let checkout = Checkout::of(s.dir.path()).unwrap();
    let SealRead::Found(seal) = store.read_seal(&checkout).unwrap() else {
        return None;
    };
    let segments = store.segments().unwrap();
    (0..seal.units()).find_map(|index| {
        let key = Digest(seal.unit(index).unwrap().k);
        match segments.pass(&key).unwrap() {
            Found::Pass(hit) if hit.record.counts.passed > 0 && hit.record.version.is_none() => {
                Some(hit.record)
            }
            _ => None,
        }
    })
}
