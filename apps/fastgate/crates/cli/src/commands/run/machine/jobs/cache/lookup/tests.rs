mod fixture;

use super::{Caller, answer, lookup};
use crate::commands::run::machine::Work;
use crate::commands::run::machine::jobs::cache::Plan;
use crate::commands::run::ordinary_cache::keyed_environment;
use fastgate_queue::SLOTS_ENV;
use fixture::{COMMAND, FILES, Fixture, GRANTED, GRANTED_FILES, hit, miss};
use std::{ffi::OsString, fs};

/// A hit writes nothing whether the home already knows this fastgate's digest or not, as after a
/// reboot or a new install, when the digest must be computed again.
#[test]
fn a_warmed_command_target_hits_through_the_batch_lookup_and_writes_nothing_under_the_home() {
    let fixture = Fixture::new(COMMAND, FILES);
    for target in ["declared", "traced"] {
        fixture.warm(target);
        for engine_known in [true, false] {
            if !engine_known {
                fixture.forget_engine_digests();
            }
            let what = format!("{target}, engine digest known: {engine_known}");
            let before = fixture.home_files();
            let credit = hit(fixture.batch(target));
            fixture.assert_unchanged(&before, &what);
            assert_credit(&credit, target);
            assert_row(&fixture, &credit, target);
            fixture.assert_unchanged(&before, &what);
        }
    }
}

fn assert_credit(credit: &super::Credit, target: &str) {
    assert_eq!(credit.origin, "warm-run");
    assert_eq!(credit.declared, target == "declared");
    let note = serde_json::to_value(credit.note()).unwrap();
    assert_eq!(note["target"], target);
    assert_eq!(note["decision"], "hit");
    let why = note["why"].as_str().unwrap();
    assert!(why.contains("from run warm-run"), "{why}");
    assert!(why.contains("operational"), "{why}");
}

/// The row is built in memory: the run folder it names is never made.
fn assert_row(fixture: &Fixture, credit: &super::Credit, target: &str) {
    let work = fixture.work();
    let run_dir = fixture.storage.path().join("runs-not-made/lookup-run");
    let row = credit.outcome(&work, &run_dir, None);
    let (_, fields, _) = row.parts();
    assert_eq!(fields["cache"][0]["decision"], "hit");
    assert_eq!(fields["cases"]["passed"], 3);
    assert_eq!(fields["cases"]["skipped"], 1);
    assert_eq!(fields["targets"][0]["name"], target);
    assert_eq!(fields["targets"][0]["status"], "passed");
    assert_eq!(fields["run_dir"], run_dir.to_str().unwrap());
    assert!(!run_dir.exists());
}

/// The batch runs in the gate's own process, whose environment is not the one the suite lane's
/// worker keys a pass with: the launcher gives that worker its own temporary folder, and the lane's
/// lease sets its slot list. Given the worker's view, the batch finds the worker's pass.
#[test]
fn a_batch_keys_with_the_lane_workers_environment_and_not_its_own() {
    let fixture = Fixture::new(COMMAND, FILES);
    let slots = (OsString::from(SLOTS_ENV), OsString::from("gpu=1"));
    let shared = || {
        std::env::vars_os().filter(|(name, _)| {
            !matches!(
                name.to_str(),
                Some("TMPDIR" | "FG_TEMP_CONTROL" | SLOTS_ENV)
            )
        })
    };
    let launched = [("TMPDIR", "/run/job/data"), ("FG_TEMP_CONTROL", "/run/job")];
    let launched = launched.map(|(name, value)| (name.into(), value.into()));
    let worker = || shared().chain(launched.clone()).chain([slots.clone()]);
    let gate = || shared().chain([("TMPDIR".into(), "/tmp/caller".into())]);
    for target in ["declared", "traced"] {
        fixture.warm_with(target, keyed_environment(worker(), true).collect());
        let lane = keyed_environment(gate().chain([slots.clone()]), true);
        hit(fixture.batch_with(target, lane.collect()));
        let why = miss(fixture.batch_with(target, keyed_environment(gate(), false).collect()));
        assert!(!why.is_empty(), "{target}");
    }
}

#[test]
fn junit_compiled_go_and_prepared_proofs_miss_with_their_reason_and_write_nothing() {
    let fixture = Fixture::new(GRANTED, GRANTED_FILES);
    let before = fixture.home_files();
    for (target, reason) in [
        ("junit", "a JUnit report"),
        ("compiled", "compiled test executables"),
        ("go", "Go test executables"),
        ("prepared", "a needed prepare step"),
    ] {
        let why = miss(fixture.batch(target));
        assert!(why.starts_with("needs a grant: "), "{target}: {why}");
        assert!(why.contains(reason), "{target}: {why}");
    }
    fixture.assert_unchanged(&before, "the grant proofs");
}

#[test]
fn the_worker_gives_the_same_decisions_through_the_same_lookup() {
    let fixture = Fixture::new(COMMAND, FILES);
    fixture.warm("declared");
    let work = fixture.work();
    let Plan::Hit(found) = lookup(&fixture.source(&work, Caller::Worker), "declared", None) else {
        panic!("the worker missed a warmed pass");
    };
    let credit = hit(fixture.batch("declared"));
    assert_eq!(found.credit.origin, credit.origin);
    assert_eq!(found.credit.declared, credit.declared);
    assert_eq!(found.credit.counts.passed, credit.counts.passed);

    fs::write(fixture.root().join("a.txt"), "red").unwrap();
    let why = miss(fixture.batch("declared"));
    let Plan::Run(pending) = lookup(&fixture.source(&work, Caller::Worker), "declared", None)
    else {
        panic!("the worker hit after an owned file changed");
    };
    let record = pending.record.expect("the target is keyable");
    assert_eq!(record.miss.as_deref(), Some(why.as_str()));
}

#[test]
fn the_worker_still_checks_a_grant_proof_after_its_admission() {
    let fixture = Fixture::new(GRANTED, GRANTED_FILES);
    let work = fixture.work();
    let Plan::Run(pending) = lookup(&fixture.source(&work, Caller::Worker), "junit", None) else {
        panic!("a JUnit pass hit before admission");
    };
    let record = pending.record.expect("a JUnit target is keyable");
    assert!(record.needs_grant);
}

#[test]
fn a_run_without_reuse_misses_and_says_why() {
    let fixture = Fixture::new(COMMAND, FILES);
    fixture.warm("declared");
    let work = Work {
        result_reuse: false,
        landing_reuse: false,
        rust_case_mode: fastgate_run::contract::RustCaseMode::TracedProducer,
        tree_samples: None,
        ..fixture.work()
    };
    let why = miss(answer(&fixture.source(&work, Caller::Batch), "declared"));
    assert_eq!(why, "result reuse is off for this run");
}

#[test]
fn runtime_case_recipe_changes_when_the_inherited_file_limit_changes() {
    use fastgate_run::contract::RustCaseMode;
    use std::{io::Write, process::Command};

    const CHILD: &str = "FG_TEST_RUNTIME_RECIPE_CHILD";
    const OUTPUT: &str = "runtime Rust recipe ";
    let fixture = Fixture::new(
        "[target.rust]\nrunner = 'rust'\nowns = ['Cargo.toml']\n",
        GRANTED_FILES,
    );
    if let Some(config) = std::env::var_os(CHILD) {
        let loaded = fastgate_config::load(&fastgate_config::LoadOptions::files_only(
            fastgate_config::Find::File(config.into()),
        ))
        .unwrap();
        let work = Work {
            loaded: &loaded,
            rust_case_mode: RustCaseMode::RetiredExecutables,
            ..fixture.work()
        };
        let source = fixture.source(&work, Caller::Worker);
        let recipe = super::super::tree::prepare_rust_fixture(&source, "rust").unwrap();
        writeln!(std::io::stderr().lock(), "{OUTPUT}{}", recipe.recipe.weak()).unwrap();
        return;
    }

    let binary = std::env::current_exe().unwrap();
    let (_, module) = module_path!().split_once("::").unwrap();
    let name =
        format!("{module}::runtime_case_recipe_changes_when_the_inherited_file_limit_changes");
    let probe = |limit: &str| {
        let result = Command::new("bash")
            .args([
                "-c",
                r#"ulimit -Sf "$1" && shift && exec "$@""#,
                "limits",
                limit,
            ])
            .arg(&binary)
            .args(["--exact", &name, "--nocapture"])
            .env(CHILD, fixture.loaded.root.join("fastgate.toml"))
            .output()
            .unwrap();
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(result.status.success(), "{stderr}");
        stderr
            .lines()
            .find_map(|line| line.strip_prefix(OUTPUT))
            .unwrap()
            .to_owned()
    };
    let low = probe("16384");
    assert_eq!(low, probe("16384"));
    assert_ne!(low, probe("32768"));
}
