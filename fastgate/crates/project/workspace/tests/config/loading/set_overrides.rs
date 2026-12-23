//! Tests for `--set <key>=<value>` overrides in the flags layer (`FG2038`).

use crate::config::common::*;
use fastgate_workspace::config::project::OneTarget;
use fastgate_workspace::config::view::explain_target::explain_target;
use fastgate_workspace::config::{DebugInfo, FlagValue, OptLevel, RunKind, load};
use std::time::Duration;

const CFG: &str = "\
[rust.test.profile]
opt-level = 1
debug = 2

[boundary.lane]
paths=['**']
[target.api]
boundary = 'lane'
runner = \"rust\"
packages = [\"api\"]
budget = \"20s\"

[target.cmd]
boundary = 'lane'
runner = \"command\"
command = [\"true\"]
junit = true
";

fn load_with_flags(
    project_toml: &str,
    global_toml: &str,
    flags: Vec<FlagValue>,
) -> Result<fastgate_workspace::config::Loaded, Vec<fastgate_diag::Diagnostic>> {
    let global_files = [("fastgate.toml", global_toml)];
    let s = Setup::new(
        &[("fastgate.toml", project_toml)],
        if global_toml.is_empty() {
            &[]
        } else {
            &global_files
        },
    );
    let mut opts = s.options(&[], &[]);
    opts.flags = flags;
    load(&opts)
}

fn with_overrides() -> fastgate_workspace::config::Loaded {
    let flags = [
        "test.budget=12s",
        "test.budget=7s",
        "test.fail-fast=false",
        "rust.test.threads=3",
        "rust.test.build-once=false",
        "rust.test.one-target=group",
        "rust.test.profile.debug=project",
        "rust.test.profile.opt-level=0",
        "rust.test.profile.incremental=true",
        "cache.env-mode=strict",
        "target.api.budget=9s",
        "target.cmd.threads=2",
        "target.cmd.timeout=5m",
    ];
    load_with_flags(CFG, "", flags.map(FlagValue::set).to_vec()).expect("valid --set flags load")
}

#[test]
fn set_overrides_typed_keys_bare_words_and_later_wins() {
    let loaded = with_overrides();
    assert_eq!(loaded.config.budget, Duration::from_secs(7));
    assert!(!loaded.config.fail_fast);
    assert!(!loaded.config.rust.build_once);
    assert_eq!(loaded.config.rust.one_target, OneTarget::Group);
    assert!(loaded.config.strict_env);

    let cmd = &loaded.config.runs["cmd"];
    assert_eq!(cmd.budget, Some(Duration::from_secs(7)));
    assert_eq!(cmd.timeout, Duration::from_secs(300));
    assert_eq!(cmd.settings.run.threads.map(|n| n.get()), Some(2));
    assert_eq!(cmd.settings.run.timeout_ms, 300_000);
}

#[test]
fn set_reaches_a_rust_targets_profile_and_explain_names_the_flag() {
    let loaded = with_overrides();
    let api = &loaded.config.runs["api"];
    assert_eq!(api.budget, Some(Duration::from_secs(9)));
    assert_eq!(api.settings.run.budget_ms, Some(9_000));
    assert_eq!(api.settings.run.threads.map(|n| n.get()), Some(3));
    let profile = &api.settings.build.profile;
    assert_eq!(profile.debug, None);
    assert_eq!(profile.opt_level, Some(OptLevel::Level(0)));
    assert_eq!(profile.incremental, Some(true));
    let RunKind::Rust(rust) = &api.kind else {
        panic!("expected rust run");
    };
    assert_eq!(rust.build.settings, api.settings.build);

    let exp = explain_target(&loaded, "api", "rust.test.profile.debug").expect("explains");
    assert_eq!(exp.value, Some(serde_json::json!("project")));
    assert_eq!(
        exp.winner.as_ref().and_then(|w| w.source.as_deref()),
        Some("flag --set rust.test.profile.debug=project")
    );
    assert_eq!(exp.losers.len(), 1);
}

#[test]
fn budget_flag_and_set_share_flags_layer_order() {
    let first = load_with_flags(
        CFG,
        "",
        vec![
            FlagValue::option("test.budget", "5s"),
            FlagValue::set("test.budget=11s"),
        ],
    )
    .expect("loads");
    assert_eq!(first.config.budget, Duration::from_secs(11));

    let second = load_with_flags(
        CFG,
        "",
        vec![
            FlagValue::set("test.budget=11s"),
            FlagValue::option("test.budget", "5s"),
        ],
    )
    .expect("loads");
    assert_eq!(second.config.budget, Duration::from_secs(5));

    // Explicit debug spelling via TOML literal vs bare word.
    let debug_lit =
        load_with_flags(CFG, "", vec![FlagValue::set("rust.test.profile.debug=0")]).expect("loads");
    let debug_word = load_with_flags(
        CFG,
        "",
        vec![FlagValue::set("rust.test.profile.debug=none")],
    )
    .expect("loads");
    assert_eq!(
        debug_lit.config.runs["api"].settings.build.profile.debug,
        Some(DebugInfo::Level(0))
    );
    assert_eq!(
        debug_lit.config.runs["api"].settings,
        debug_word.config.runs["api"].settings
    );
}

#[test]
fn set_refuses_disallowed_legacy_machine_nonexistent_target_and_malformed_values() {
    for (arg, want_fragment) in [
        ("ram.budget=0", "[ram] belongs to the machine"),
        (
            "reserve.disk-floor=1GiB",
            "[reserve] belongs to the machine",
        ),
        ("defaults.budget=5s", "test.budget"),
        ("rust.build-once=false", "rust.test.build-once"),
        ("rust.test-profile.debug=0", "rust.test.profile.debug"),
        ("general.id=other", "cannot be set with `--set`"),
        ("project.id=other", "cannot be set with `--set`"),
        (
            "retention.clean-old-builds=false",
            "cannot be set with `--set`",
        ),
        ("target.api.runner=go", "budget`, `threads` or `timeout`"),
        ("target.missing.budget=5s", "no target is called `missing`"),
        ("no_equals_here", "expected `<key>=<value>`"),
        ("=value", "key before `=` is empty"),
        ("test.budget=", "missing value after `=`"),
        ("test.budget=\"unterminated", "could not parse"),
    ] {
        let err = load_with_flags(CFG, "", vec![FlagValue::set(arg)]).expect_err(arg);
        assert_eq!(err[0].code.id, "FG2038", "{arg}: {err:#?}");
        assert!(
            err[0].cause.contains(want_fragment),
            "{arg}: expected `{want_fragment}` in `{}`",
            err[0].cause
        );
    }

    // Schema-typed rejections (wrong type / invalid value) even when overridden later.
    let bad_earlier = load_with_flags(
        CFG,
        "",
        vec![
            FlagValue::set("rust.test.threads=0"),
            FlagValue::set("rust.test.threads=4"),
        ],
    )
    .expect_err("earlier invalid --set must not be hidden by later valid --set");
    assert!(!bad_earlier.is_empty());
}

#[test]
fn run_reserve_stays_out_of_project_files_even_with_a_flag() {
    let text = format!("{CFG}\n[reserve]\ncpu='1'\n");
    let error = load_with_flags(&text, "", vec![]).unwrap_err();
    assert_eq!(error[0].code.id, "FG2038");
    assert!(load_with_flags(&text, "", vec![FlagValue::set("reserve.cpu=0")]).is_err());
}

#[test]
fn run_reserve_validates_each_value_and_allows_only_three_keys() {
    let home = "[reserve]\ncpu='20%'\nmemory='3GiB'\n";
    for invalid in [
        "reserve.cpu=101%",
        "reserve.cpu=-1",
        "reserve.memory=bogus",
        "reserve.memory-floor=2",
        "reserve.disk-floor=1GiB",
        "reserve.starve-after=1s",
    ] {
        assert!(
            load_with_flags(
                CFG,
                home,
                vec![FlagValue::set(invalid), FlagValue::set("reserve.cpu=0")]
            )
            .is_err(),
            "{invalid}"
        );
    }
    let flags = [
        "reserve.cpu=10%",
        "reserve.cpu=0",
        "reserve.memory-floor=512MiB",
        "test.budget=1s",
    ];
    let loaded = load_with_flags(CFG, home, flags.map(FlagValue::set).to_vec()).unwrap();
    assert_eq!(loaded.config.budget, Duration::from_secs(1));
    let rows = fastgate_workspace::config::view::show::set_values(&loaded);
    let cpu = rows.iter().find(|r| r.key == "reserve.cpu").unwrap();
    assert_eq!(cpu.value, "0");
    assert_eq!(cpu.overrides[0].value, "20%");
}
