use super::{Sample, assert_read_only_hit, guard_off, sample, set_input, target_hit};
use crate::common::warm::{assert_hit, settle_inputs, until_hit};
use crate::common::{code, fx_shadow, git};
use fastgate_home::{Home, Located, ProjectId, Source};
use fastgate_passes::{Found, Store};
use fastgate_run::{command::per_file, process::stable_temp::StableTemp};
use fastgate_tree::Digest;
use serde_json::Value;
use std::{fs, os::unix::fs::DirBuilderExt};

const COMMAND: &str = r#"
[project]
id = "scratch-portability-fixture"

[target.t]
runner = "command"
command = ["/bin/sh", "-c", 'read -r input < input.txt && test "$input" != fail']
"#;

fn run_shared(checkout: &Sample, owner: &Sample, exit: i32) -> Value {
    run_with_rate(checkout, owner, exit, "0")
}

fn run_with_rate(checkout: &Sample, owner: &Sample, exit: i32, rate: &str) -> Value {
    run_in_shared_home(checkout, owner, &["run", "--cache", "t"], exit, rate)
}

fn run_in_shared_home(
    checkout: &Sample,
    owner: &Sample,
    command: &[&str],
    exit: i32,
    rate: &str,
) -> Value {
    let home = owner.home.path();
    let fastgate = home.join("fastgate");
    let queue = owner.runtime();
    let runtime = home.join("scratch-runtime");
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&runtime)
        .unwrap();
    let env = [
        ("FASTGATE_HOME", fastgate.as_path()),
        ("FASTGATE_PRIVATE_QUEUE", queue.as_path()),
        ("FG_TEST_RUNTIME", runtime.as_path()),
        ("FG_TEST_VIEW_RUNTIME", owner.views.path()),
        ("HOME", home),
    ]
    .map(|(name, value)| (name, value.to_str().unwrap()));
    let landing = command
        .contains(&"--landing-reuse")
        .then_some(("CTL_MERGE", "1"));
    let landing = landing.as_slice();
    let (doc, output) = checkout.json_with_closed_inheritance(
        command,
        &[
            &env[..],
            landing,
            &[
                ("PATH", "/usr/bin:/bin"),
                ("FASTGATE_CACHE_SAMPLE_BPS", rate),
            ],
        ]
        .concat(),
    );
    assert_eq!(code(&output), exit, "{doc}");
    doc
}

#[test]
fn a_declared_portable_command_hits_in_a_fresh_checkout_without_writes() {
    if guard_off() {
        return;
    }
    let config = format!("{COMMAND}path-independent = true\n");
    let left = sample(&config);
    let right = sample(&config);
    until_hit(&left, &[], || run_shared(&left, &left, 0), target_hit);
    settle_inputs(&right, &[left.home.path()]);
    let hit = assert_read_only_hit(&left, || run_shared(&right, &left, 0), target_hit);
    assert_eq!(hit["cache"][0]["cross_checkout_credits"], 1);

    set_input(&right, "fail\n");
    settle_inputs(&right, &[left.home.path()]);
    let changed = run_shared(&right, &left, 1);
    assert!(!target_hit(&changed), "{changed}");
    assert_hit(run_shared(&left, &left, 0), target_hit);
}

#[test]
fn an_undeclared_command_cannot_reuse_while_observing_a_different_checkout_name() {
    if guard_off() {
        return;
    }
    let root_sensitive = r#"read -r input < input.txt && test "${PWD##*/}" = "$input""#;
    let config = COMMAND.replace(
        r#"read -r input < input.txt && test "$input" != fail"#,
        root_sensitive,
    );
    let left = sample(&config);
    let right = sample(&config);
    let expected = left.dir.path().file_name().unwrap().to_str().unwrap();
    let input = format!("{expected}\n");
    set_input(&left, &input);
    set_input(&right, &input);
    until_hit(&left, &[], || run_shared(&left, &left, 0), target_hit);
    settle_inputs(&right, &[left.home.path()]);
    let rejected = run_shared(&right, &left, 1);
    assert!(!target_hit(&rejected), "{rejected}");
}

fn shared_store(owner: &Sample) -> Option<Store> {
    let home = Home::open(&Located {
        path: owner.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .unwrap();
    let project = ProjectId::explicit("scratch-portability-fixture").unwrap();
    fastgate_reuse::open_existing_store(&home, &project).unwrap()
}

fn stored_recipe(owner: &Sample) -> Option<Digest> {
    let store = shared_store(owner)?;
    let key = super::sealed_pass_keys(owner, &store).first().copied()?;
    match store.segments().unwrap().pass(&key).unwrap() {
        Found::Pass(hit) => Some(hit.record.weak),
        Found::Miss(_) => None,
    }
}

#[test]
fn only_a_verified_rerun_of_a_foreign_pass_trains_the_recipe_hedge() {
    if guard_off() {
        return;
    }
    let config = format!("{COMMAND}path-independent = true\n");
    let left = sample(&config);
    let right = sample(&config);
    let forced = "10000";
    until_hit(
        &left,
        &[],
        || run_with_rate(&left, &left, 0, forced),
        |_| stored_recipe(&left).is_some(),
    );
    let weak = stored_recipe(&left).unwrap();
    let store = shared_store(&left).unwrap();
    run_with_rate(&left, &left, 0, forced);
    assert_eq!(store.cross_clean_count(&weak).unwrap(), 0);
    settle_inputs(&right, &[left.home.path()]);
    let sampled = run_with_rate(&right, &left, 0, forced);
    assert!(!target_hit(&sampled), "{sampled}");
    assert_eq!(store.cross_clean_count(&weak).unwrap(), 1, "{sampled}");
}

#[test]
fn a_sampled_junit_count_disagreement_quarantines_the_foreign_answer() {
    if guard_off() {
        return;
    }
    let (left, right) = junit_checkouts();
    let forced = "10000";
    until_hit(
        &left,
        &[],
        || run_with_rate(&left, &left, 0, forced),
        |_| stored_recipe(&left).is_some(),
    );
    let weak = stored_recipe(&left).unwrap();
    let store = shared_store(&left).unwrap();
    settle_inputs(&right, &[left.home.path()]);
    let fresh = run_with_rate(&right, &left, 0, forced);
    assert_eq!(fresh["cases"]["passed"], 2, "{fresh}");
    assert_eq!(store.cross_clean_count(&weak).unwrap(), 0, "{fresh}");
    assert_eq!(fresh["cache"][0]["decision"], "unkeyable", "{fresh}");
    assert_eq!(
        fresh["cache"][0]["why"], "the sampled cross-checkout test counts differed",
        "{fresh}"
    );
    assert!(store.is_quarantined(&weak).unwrap(), "{fresh}");
}

#[test]
fn a_landing_count_disagreement_is_red_and_quarantines_the_recipe() {
    if guard_off() {
        return;
    }
    let checkout = junit_landing_checkout();
    let args = ["gate", "--delta", "HEAD~1", "--landing-reuse"];
    let land = |exit| run_in_shared_home(&checkout, &checkout, &args, exit, "10000");
    until_hit(
        &checkout,
        &[],
        || land(0),
        |_| stored_recipe(&checkout).is_some(),
    );
    let store = shared_store(&checkout).unwrap();
    let key = super::sealed_pass_keys(&checkout, &store)[0];
    let weak = plant_wrong_count(&store, key, None);
    let dissent = land(1);
    assert!(dissent.to_string().contains("FG6017"), "{dissent}");
    assert!(store.is_quarantined(&weak).unwrap(), "{dissent}");
    assert!(store.attempts(&weak).unwrap().is_resolved());
}

#[test]
fn a_landing_runs_fresh_when_its_signed_pass_relied_on_external_age() {
    if guard_off() {
        return;
    }
    let checkout = junit_landing_checkout();
    let args = ["gate", "--delta", "HEAD~1", "--landing-reuse"];
    let land = || run_in_shared_home(&checkout, &checkout, &args, 0, "10000");
    until_hit(&checkout, &[], land, |_| stored_recipe(&checkout).is_some());
    let store = shared_store(&checkout).unwrap();
    let key = super::sealed_pass_keys(&checkout, &store)[0];
    let weak = plant_wrong_count(&store, key, Some("external file accepted by age"));
    let fresh = land();
    let note = &fresh["rungs"][2]["details"]["cache"][0];
    assert_eq!(note["decision"], "miss", "{fresh}");
    assert!(
        note["why"].as_str().unwrap().contains("landing allowlist"),
        "{fresh}"
    );
    assert!(!store.is_quarantined(&weak).unwrap());
}

fn plant_wrong_count(store: &Store, key: Digest, reason: Option<&str>) -> Digest {
    let segments = store.segments().unwrap();
    let Found::Pass(hit) = segments.pass(&key).unwrap() else {
        panic!("missing seeded pass")
    };
    let mut record = hit.record;
    assert!(
        fastgate_reuse::landing_lane(&record.lane).is_ok(),
        "{}",
        record.lane
    );
    let weak = record.weak;
    let shape = segments.shape(&record.shape).unwrap();
    let coverage = segments.coverage(&record.coverage).unwrap().unwrap();
    record.counts.passed += 1;
    if let Some(reason) = reason {
        record.lane = record.lane.weaken(reason).unwrap();
    }
    let attempt = store.begin(&weak).unwrap();
    let mut batch = fastgate_passes::Batch::new();
    batch.pass(record, &shape, &coverage).unwrap();
    store.publish(&batch, &[&attempt]).unwrap().unwrap();
    attempt.end().unwrap();
    weak
}

fn junit_landing_checkout() -> Sample {
    let sample = crate::analysis::gate::fixture();
    let root = sample.dir.path();
    let basename = root.file_name().unwrap().to_str().unwrap();
    let config = fs::read_to_string(root.join("fastgate.toml")).unwrap();
    let needle = r#"command = ["/bin/sh", "-c", "test \"$(cat verdict.txt)\" = pass"]"#;
    assert!(config.contains(needle));
    let junit = r#"command = ["/bin/sh", "verify-junit"]
junit = true
path-independent = true"#;
    fs::write(
        root.join("fastgate.toml"),
        format!(
            "[project]\nid = \"scratch-portability-fixture\"\n{}",
            config.replace(needle, junit)
        ),
    )
    .unwrap();
    fs::write(
        root.join("verify-junit"),
        junit_script(basename, "verdict.txt", "pass"),
    )
    .unwrap();
    git(root, &["add", "--", "fastgate.toml", "verify-junit"]);
    git(root, &["commit", "-qm", "configure counted command"]);
    sample
}

fn junit_checkouts() -> (Sample, Sample) {
    let config = r#"
[project]
id = "scratch-portability-fixture"

[target.t]
runner = "command"
command = ["/bin/sh", "verify-junit"]
junit = true
path-independent = true
"#;
    let left = sample(config);
    let right = sample(config);
    let basename = left.dir.path().file_name().unwrap().to_str().unwrap();
    let script = junit_script(basename, "input.txt", "A");
    for sample in [&left, &right] {
        fs::write(sample.dir.path().join("verify-junit"), &script).unwrap();
    }
    (left, right)
}

fn junit_script(basename: &str, input: &str, expected: &str) -> String {
    r#"
read -r input < @INPUT@ && test "$input" = @EXPECTED@ || exit 1
set -- first
test "${PWD##*/}" = "@LEFT@" || set -- first second
{
    printf '<testsuite tests="%s">' "$#"
    for name in "$@"; do
        printf '<testcase name="%s" time="0.01"><properties><property name="fastgate.retries" value="0"/></properties></testcase>' "$name"
    done
    printf '%s\n' '</testsuite>'
} > "$FASTGATE_JUNIT"
"#
    .replace("@LEFT@", basename)
    .replace("@INPUT@", input)
    .replace("@EXPECTED@", expected)
}

#[test]
fn a_mixed_cut4_gate_counts_the_unchanged_file_from_another_worktree() {
    if guard_off() {
        return;
    }
    let left = cut4_checkout();
    let right = cut4_checkout();
    until_hit(
        &left,
        &[],
        || run_in_shared_home(&left, &left, &["run", "--cache", "app-tests"], 0, "0"),
        target_hit,
    );
    fs::write(right.dir.path().join("a.spec"), "edited\n").unwrap();
    settle_inputs(&right, &[left.home.path()]);
    let gate = run_in_shared_home(&right, &left, &["gate", "--all"], 0, "0");
    let details = &gate["rungs"][2]["details"];
    let note = &details["cache"][0];
    assert_eq!(gate["cross_checkout_credits"], 1, "{gate}");
    assert_eq!(note["target"], "app-tests", "{gate}");
    assert_eq!(note["cross_checkout_credits"], 1, "{gate}");
    assert!(
        note["why"]
            .as_str()
            .unwrap()
            .contains("Reused 1 files, judged 1 of 1 scheduled files"),
        "{gate}"
    );
    assert_eq!(details["cases"]["passed"], 2, "{gate}");
    let scratch = |file| {
        StableTemp::path_for(
            &left.home.path().join("fastgate"),
            right.dir.path(),
            &per_file::scratch_key("app-tests", file),
        )
        .unwrap()
    };
    assert!(scratch("a.spec").is_dir(), "{gate}");
    assert!(!scratch("b.spec").exists(), "{gate}");
}

fn cut4_checkout() -> Sample {
    let sample = crate::analysis::gate::fixture();
    let root = sample.dir.path();
    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap();
    let whole = r#"command = ["/bin/sh", "-c", "test \"$(cat verdict.txt)\" = pass"]"#;
    let files = r#"per-file = { files = ["*.spec"], command = ["/bin/sh", "./verify-files", "{file}"] }
path-independent = true"#;
    assert!(text.contains(whole));
    fs::write(
        config,
        format!(
            "[project]\nid = \"scratch-portability-fixture\"\n{}",
            text.replace(whole, files)
        ),
    )
    .unwrap();
    fs::write(
        root.join("verify-files"),
        "read -r input < \"$1\" && test -n \"$input\"\n",
    )
    .unwrap();
    fs::write(root.join("a.spec"), "same\n").unwrap();
    fs::write(root.join("b.spec"), "same\n").unwrap();
    git(
        root,
        &[
            "add",
            "--",
            "fastgate.toml",
            "a.spec",
            "b.spec",
            "verify-files",
        ],
    );
    fx_shadow::enable_reuse(&sample);
    sample
}
