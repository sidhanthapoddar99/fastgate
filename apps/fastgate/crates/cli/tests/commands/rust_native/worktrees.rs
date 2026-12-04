//! Portable Clippy keys must retain the exact inputs of a completed check.

use super::{CONFIG, LIB, configure_project, git};
use crate::common::{LIGHT_JOBS, Sample, code, fx_shadow, warm::until_hit};
use serde_json::Value;
use std::fs;
use std::process::Command;

const PROJECT: &str = "xw-clippy-fixture";

#[test]
fn a_verified_cold_clippy_pass_crosses_to_a_checkout_without_a_build() {
    let first = cold_project();
    let second = cold_project();
    let target = cargo_target(&first, &second);
    assert!(!target.exists(), "the second checkout has never built");
    warm_cold(&first);

    let shared = report(&first, &second, 0);
    assert_eq!(decision(&shared), "hit", "{shared:#}");
    assert!(
        shared["cache"][0]["lane"]
            .as_str()
            .unwrap()
            .starts_with("operational")
    );
    assert!(
        !target.exists(),
        "the lookup left the build directory absent"
    );

    fs::write(
        second.dir.path().join("src/lib.rs"),
        format!("{LIB}// bad-type\n"),
    )
    .unwrap();
    let edited = report(&first, &second, 1);
    assert_eq!(decision(&edited), "miss", "{edited:#}");
    assert_eq!(edited["units"][0]["findings"][0]["rule"], "E0308");
}

#[test]
fn a_clippy_target_without_a_declaration_keeps_its_build_owner() {
    let first = project(false);
    let second = project(false);
    warm(&first);

    let local = report(&first, &second, 0);
    assert_eq!(decision(&local), "miss", "{local:#}");
    assert!(cargo_target(&first, &second).is_dir());
}

#[test]
fn a_preexisting_cargo_artifact_does_not_earn_a_shareable_pass() {
    let first = project(true);
    let second = project(true);
    for checkout in [&first, &second] {
        let target = cargo_target(&first, checkout);
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("previous.rmeta"), b"old compiler output").unwrap();
    }
    crate::common::warm::settle_inputs(&first, &[second.dir.path()]);
    let env = [("FG_FIXTURE_READ_PRIOR_ARTIFACT", "1")];
    let recorded = report_with_env(&first, &first, 0, &env);
    assert_eq!(decision(&recorded), "miss", "{recorded:#}");
    assert!(why(&recorded).contains("previous.rmeta"), "{recorded:#}");

    let other = report_with_env(&first, &second, 0, &env);
    assert_eq!(decision(&other), "miss", "{other:#}");
}

#[test]
fn an_absent_build_beneath_a_linked_lint_folder_cannot_hit() {
    let first = cold_project();
    let second = cold_project();
    let first_build = cargo_target(&first, &first);
    assert!(
        first_build.parent().unwrap().is_dir(),
        "fixture setup must create the lint cache share before settling"
    );
    assert!(!first_build.exists(), "the first check needs a cold build");
    warm_cold(&first);
    let build = cargo_target(&first, &second);
    let lint = build.parent().unwrap();
    let moved = lint.with_file_name("displaced-lint");
    fs::rename(lint, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, lint).unwrap();

    let refused = report(&first, &second, 3);
    assert_eq!(decision(&refused), "miss", "{refused:#}");
}

#[test]
fn an_agreeing_foreign_clippy_sample_trains_the_recipe_hedge() {
    let first = cold_project();
    let second = cold_project();
    let rate = [("FASTGATE_CACHE_SAMPLE_BPS", "10000")];
    until_hit(
        &first,
        &[],
        || cold_report(&first, &rate),
        |_| saved_clippy_pass(&first).is_some(),
    );
    let pass = saved_clippy_pass(&first).unwrap();
    let store = shared_store(&first).unwrap();
    let local = cold_report(&first, &rate);
    assert!(
        why(&local).contains("the matching pass already exists"),
        "{local:#}"
    );
    assert_eq!(store.cross_clean_count(&pass.weak).unwrap(), 0);

    crate::common::warm::settle_inputs(&second, &[first.home.path()]);
    let foreign = report_with_env(&first, &second, 0, &rate);
    assert!(why(&foreign).contains("shadow agreed"), "{foreign:#}");
    assert_eq!(
        store.cross_clean_count(&pass.weak).unwrap(),
        1,
        "{foreign:#}"
    );
}

fn saved_clippy_pass(owner: &Sample) -> Option<fastgate_tree::PassRecord> {
    use fastgate_passes::{Checkout, Found, SealRead};
    let store = shared_store(owner)?;
    let checkout = Checkout::of(owner.dir.path()).unwrap();
    let SealRead::Found(seal) = store.read_seal(&checkout).unwrap() else {
        return None;
    };
    let saved = seal.unit(0)?;
    match store
        .segments()
        .unwrap()
        .pass(&fastgate_tree::Digest(saved.k))
        .unwrap()
    {
        Found::Pass(hit) => Some(hit.record),
        Found::Miss(_) => None,
    }
}

fn shared_store(owner: &Sample) -> Option<fastgate_passes::Store> {
    let project = fastgate_home::ProjectId::explicit(PROJECT).unwrap();
    fastgate_reuse::open_existing_store(&fx_shadow::cache_home(owner), &project).unwrap()
}

fn why(doc: &Value) -> &str {
    doc["cache"][0]["why"].as_str().unwrap()
}

fn project(portable: bool) -> Sample {
    let sample = configure_project(Sample::with_home(tempfile::tempdir().unwrap()));
    let settings = if portable {
        CONFIG.replace(
            "runner = \"clippy\"",
            "runner = \"clippy\"\npath-independent = true",
        )
    } else {
        CONFIG.to_owned()
    };
    fs::write(
        sample.dir.path().join("fastgate.toml"),
        format!("[project]\nid = '{PROJECT}'\n{settings}"),
    )
    .unwrap();
    git(
        sample.dir.path(),
        &["commit", "-qam", "Set shared Clippy policy"],
    );
    fx_shadow::enable_reuse(&sample);
    fx_shadow::prepare_clippy(&sample, Some(PROJECT));
    fs::create_dir_all(sample.home.path().join(".cargo")).unwrap();
    sample
}

fn warm(sample: &Sample) {
    until_hit(
        sample,
        &[],
        || report(sample, sample, 0),
        |doc| decision(doc) == "hit",
    );
}

fn cold_project() -> Sample {
    let sample = project(true);
    let bin = fx_shadow::rustup_home(&sample).join("toolchains/1.100.1-test-fixture/bin");
    let cargo = bin.join("cargo");
    fs::rename(&cargo, bin.join("cargo-script")).unwrap();
    let source = bin.join("cold_cargo.c");
    fs::write(&source, include_str!("worktrees/cold_cargo.c")).unwrap();
    let output = Command::new("cc")
        .env("TMPDIR", &bin)
        .arg(&source)
        .arg("-o")
        .arg(&cargo)
        .output()
        .expect("compile the cold Cargo fixture");
    assert!(output.status.success(), "{output:?}");
    for exe in ["rustc", "cargo-clippy", "clippy-driver"] {
        fs::copy(&cargo, bin.join(exe)).unwrap();
    }
    sample
}

fn warm_cold(sample: &Sample) {
    until_hit(
        sample,
        &[],
        || cold_report(sample, &[]),
        |doc| decision(doc) == "hit",
    );
}

fn cold_report(sample: &Sample, extra: &[(&str, &str)]) -> Value {
    let target = cargo_target(sample, sample);
    if target.is_dir() {
        let previous = tempfile::tempdir_in(sample.home.path()).unwrap();
        fs::rename(&target, previous.path().join("build")).unwrap();
    }
    report_with_env(sample, sample, 0, extra)
}

fn report(owner: &Sample, checkout: &Sample, expected: i32) -> Value {
    report_with_env(owner, checkout, expected, &[])
}

fn report_with_env(
    owner: &Sample,
    checkout: &Sample,
    expected: i32,
    extra: &[(&str, &str)],
) -> Value {
    let rustup = fx_shadow::rustup_home(checkout);
    let cargo = owner.home.path().join(".cargo");
    let env = [
        LIGHT_JOBS,
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
        ("PATH", &fx_shadow::path(checkout)),
        ("FG_FIXTURE_EXCLUSIVE_ARTIFACTS", "1"),
        ("CARGO_HOME", cargo.to_str().unwrap()),
        ("RUSTUP_HOME", rustup.to_str().unwrap()),
    ];
    let out = owner.run_in(
        checkout.dir.path(),
        &["lint", "clippy", "--changed", "HEAD~1", "--json"],
        &[env.as_slice(), extra].concat(),
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("JSON report");
    assert_eq!(code(&out), expected, "{doc:#}");
    doc
}

fn decision(doc: &Value) -> &str {
    doc["cache"][0]["decision"]
        .as_str()
        .unwrap_or_else(|| panic!("no cache decision: {doc:#}"))
}

fn cargo_target(owner: &Sample, checkout: &Sample) -> std::path::PathBuf {
    let project = fastgate_home::ProjectId::explicit(PROJECT).unwrap();
    fastgate_lint::run::clippy_target_dir(
        &fx_shadow::cache_home(owner),
        &project,
        checkout.dir.path(),
    )
}
