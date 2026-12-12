//! Tests for Rust test-profile override tables, never-change enforcement (`FG2037`),
//! project-only Clippy scope keys (`FG2018` / `FG2038`), wide-table contests, and `explain_target`.

use crate::config::common::*;
use fastgate_diag::codes::config as code;
use fastgate_workspace::check::ClippyOptions;
use fastgate_workspace::config::view::explain_target::explain_target;
use fastgate_workspace::config::{
    DebugInfo, FlagValue, OptLevel, ProfileValue, RunKind, SplitDebuginfo, load,
};
use std::num::NonZeroU32;

const RUST_TARGET: &str = "\
[target.api]
runner = \"rust\"
packages = [\"api\"]
";

const CLIPPY_TARGETS: &str = "\
[target.rust-lint]
rung = \"lint\"
runner = \"clippy\"
version = \"0.1.90\"
reads = [\"**/*.rs\"]

[target.rust-types]
rung = \"typecheck\"
runner = \"clippy\"
version = \"0.1.90\"
reads = [\"**/*.rs\"]
";

fn rust_profile(
    loaded: &fastgate_workspace::config::Loaded,
    target: &str,
) -> fastgate_workspace::config::TestProfile {
    let RunKind::Rust(r) = &loaded.config.runs[target].kind else {
        panic!("expected rust target {target}");
    };
    (*r.build.settings.profile).clone()
}

#[test]
fn forbidden_rust_settings_fail_with_fg2037_across_every_table_and_global() {
    let cases = [
        (
            "[rust.test.profile]\ndebug-assertions = false\n",
            "rust.test.profile.debug-assertions",
        ),
        (
            "[rust.test.profile]\noverflow-checks = false\n",
            "rust.test.profile.overflow-checks",
        ),
        (
            "[rust.test.profile]\npanic = \"abort\"\n",
            "rust.test.profile.panic",
        ),
        ("[rust.test.profile]\nlto = true\n", "rust.test.profile.lto"),
        (
            "[rust.test.profile]\nrpath = true\n",
            "rust.test.profile.rpath",
        ),
        (
            "[rust.test.profile]\nstrip = \"symbols\"\n",
            "rust.test.profile.strip",
        ),
        (
            "[rust.test.profile.build-override]\nopt-level = 2\n",
            "rust.test.profile.build-override",
        ),
        (
            "[rust.test.profile.dependencies]\noverflow-checks = false\n",
            "rust.test.profile.dependencies.overflow-checks",
        ),
        (
            "[rust.test.profile.package.api]\npanic = \"abort\"\n",
            "rust.test.profile.package.api.panic",
        ),
        ("[rust]\nfeatures = [\"a\"]\n", "rust.features"),
        ("[rust]\ncfg = [\"foo\"]\n", "rust.cfg"),
        ("[rust]\nrustflags = [\"-C\", \"lto\"]\n", "rust.rustflags"),
        (
            "[rust.test]\nrun-ignored = \"all\"\n",
            "rust.test.run-ignored",
        ),
        ("[rust.lint]\ndeny = [\"warnings\"]\n", "rust.lint.deny"),
        ("[rust.release]\nopt-level = 3\n", "rust.release"),
    ];
    for (snippet, expected_key) in cases {
        let project = format!("{snippet}{RUST_TARGET}");
        let s = Setup::new(&[("fastgate.toml", &project)], &[]);
        let err = s.load(&[], &[]).expect_err(expected_key);
        assert!(
            err.iter().any(|d| d.code.id == code::FORBIDDEN_SETTING.id
                && d.location.as_ref().and_then(|l| l.key.as_deref()) == Some(expected_key)
                && d.location.as_ref().and_then(|l| l.line).is_some()),
            "expected FG2037 for {expected_key}, got: {err:#?}"
        );
        assert!(
            !err.iter().any(|d| d.code.id == code::UNKNOWN_KEY.id),
            "FG2037 must not also emit FG2010 for {expected_key}: {err:#?}"
        );
    }

    // Forbidden settings are hard errors in global config too (never downgraded to warnings).
    let s = Setup::new(
        &[("fastgate.toml", RUST_TARGET)],
        &[(
            "fastgate.toml",
            "[rust.test.profile]\noverflow-checks = false\n",
        )],
    );
    let err = s.load(&[], &[]).expect_err("global FG2037");
    assert!(
        err.iter().any(|d| d.code.id == code::FORBIDDEN_SETTING.id),
        "{err:#?}"
    );
}

#[test]
fn crate_named_like_a_forbidden_key_is_allowed_under_package_table() {
    let project = format!(
        "[rust.test.profile.package.panic]\nopt-level = 0\n\
         [rust.test.profile.package.strip]\ndebug = 0\n{RUST_TARGET}"
    );
    let s = Setup::new(&[("fastgate.toml", &project)], &[]);
    let loaded = s.load(&[], &[]).expect("crate named panic or strip loads");
    let prof = rust_profile(&loaded, "api");
    assert_eq!(
        prof.package["panic"].opt_level,
        Some(ProfileValue::Value(OptLevel::Level(0)))
    );
    assert_eq!(
        prof.package["strip"].debug,
        Some(ProfileValue::Value(DebugInfo::Level(0)))
    );
}

#[test]
fn dependencies_debug_and_split_debuginfo_join_as_one_wide_table_contest() {
    // Global sets .dependencies.debug = 2, project sets [rust.test.profile] debug = 0:
    // higher file wins even through wider table, so dependencies get 0 (collapsed into base).
    let global = "[rust.test.profile.dependencies]\ndebug = 2\nsplit-debuginfo = \"packed\"\n";
    let project =
        format!("[rust.test.profile]\ndebug = 0\nsplit-debuginfo = \"off\"\n{RUST_TARGET}");
    let s = Setup::new(&[("fastgate.toml", &project)], &[("fastgate.toml", global)]);
    let loaded = s.load(&[], &[]).expect("loads");
    let prof = rust_profile(&loaded, "api");
    assert_eq!(prof.debug, Some(DebugInfo::Level(0)));
    assert_eq!(prof.split_debuginfo, Some(SplitDebuginfo::Off));
    assert_eq!(prof.dependencies.debug, None);
    assert_eq!(prof.dependencies.split_debuginfo, None);

    let exp = explain_target(&loaded, "api", "rust.test.profile.dependencies.debug").unwrap();
    assert_eq!(exp.value, Some(serde_json::json!(0)));
    assert_eq!(exp.losers.len(), 1);
    assert!(exp.losers[0].reason.contains("higher file"));

    // Inside one file, narrower .dependencies beats [rust.test.profile].
    let same_file = format!(
        "[rust.test.profile]\ndebug = 0\n[rust.test.profile.dependencies]\ndebug = \"project\"\n{RUST_TARGET}"
    );
    let s2 = Setup::new(&[("fastgate.toml", &same_file)], &[]);
    let l2 = s2.load(&[], &[]).expect("loads");
    let p2 = rust_profile(&l2, "api");
    assert_eq!(p2.debug, Some(DebugInfo::Level(0)));
    assert_eq!(p2.dependencies.debug, Some(ProfileValue::Project));
}

#[test]
fn clippy_scope_keys_resolve_in_project_and_include() {
    let project = format!(
        "[general]\ninclude = [\"extra-clippy.toml\"]\n\
         [rust]\nall-targets = false\n\
         [rust.lint]\nno-deps = false\nthreads = 3\n{CLIPPY_TARGETS}"
    );
    let inc = "[rust.typecheck]\nall-targets = true\nthreads = 2\n";
    let s = Setup::new(
        &[("fastgate.toml", &project), ("extra-clippy.toml", inc)],
        &[],
    );
    let loaded = s.load(&[], &[]).expect("project + include loads");
    let lint = &loaded.config.checks["rust-lint"];
    let types = &loaded.config.checks["rust-types"];
    assert_eq!(
        lint.unit.clippy,
        ClippyOptions {
            all_targets: false,
            no_deps: false,
        }
    );
    assert_eq!(lint.threads, NonZeroU32::new(3));
    assert_eq!(
        types.unit.clippy,
        ClippyOptions {
            all_targets: true,
            no_deps: true,
        }
    );
    assert_eq!(types.threads, NonZeroU32::new(2));

    let exp_lint = explain_target(&loaded, "rust-lint", "rust.lint.all-targets").unwrap();
    assert!(exp_lint.applies);
    assert!(exp_lint.in_pass_key);
    assert!(!exp_lint.in_group_key);
    assert_eq!(exp_lint.value, Some(serde_json::json!(false)));

    let exp_threads = explain_target(&loaded, "rust-lint", "rust.lint.threads").unwrap();
    assert!(exp_threads.applies);
    assert!(!exp_threads.in_pass_key);
    assert_eq!(exp_threads.value, Some(serde_json::json!(3)));
}

#[test]
fn clippy_scope_keys_are_refused_in_global_local_extra_and_set() {
    // Refused with FG2018 in global, local, and extra JSON.
    for (file, is_global) in [
        ("fastgate.toml", true),
        ("fastgate.local.toml", false),
        ("fastgate.extra.json", false),
    ] {
        let content = if file.ends_with(".json") {
            r#"{"rust": {"lint": {"all-targets": false}}}"#
        } else {
            "[rust.lint]\nall-targets = false\n"
        };
        let s = if is_global {
            Setup::new(&[("fastgate.toml", CLIPPY_TARGETS)], &[(file, content)])
        } else {
            Setup::new(&[("fastgate.toml", CLIPPY_TARGETS), (file, content)], &[])
        };
        let err = s.load(&[], &[]).expect_err(file);
        assert!(
            err.iter().any(|d| d.code.id == code::NOT_IN_INCLUDE.id),
            "expected FG2018 for {file}, got: {err:#?}"
        );
    }

    // Refused with FG2038 via --set.
    let s = Setup::new(&[("fastgate.toml", CLIPPY_TARGETS)], &[]);
    let mut opts = s.options(&[], &[]);
    opts.flags = vec![FlagValue::set("rust.lint.all-targets=false")];
    let err = load(&opts).expect_err("set scope key");
    assert!(
        err.iter().any(|d| d.code.id == code::BAD_SET.id),
        "expected FG2038, got: {err:#?}"
    );
}

#[test]
fn set_supports_all_new_profile_and_clippy_thread_keys() {
    let project = format!("{RUST_TARGET}{CLIPPY_TARGETS}");
    let s = Setup::new(&[("fastgate.toml", &project)], &[]);
    let mut opts = s.options(&[], &[]);
    opts.flags = [
        "rust.test.profile.codegen-units=8",
        "rust.test.profile.split-debuginfo=unpacked",
        "rust.test.profile.dependencies.opt-level=2",
        "rust.test.profile.package.api.opt-level=1",
        "rust.lint.threads=2",
    ]
    .map(FlagValue::set)
    .to_vec();
    let loaded = load(&opts).expect("loads with --set");
    let prof = rust_profile(&loaded, "api");
    assert_eq!(prof.codegen_units, NonZeroU32::new(8));
    assert_eq!(prof.split_debuginfo, Some(SplitDebuginfo::Unpacked));
    assert_eq!(
        prof.dependencies.opt_level,
        Some(ProfileValue::Value(OptLevel::Level(2)))
    );
    assert_eq!(
        prof.package["api"].opt_level,
        Some(ProfileValue::Value(OptLevel::Level(1)))
    );
    assert_eq!(
        loaded.config.checks["rust-lint"].threads,
        NonZeroU32::new(2)
    );
}

#[test]
fn versioned_package_keeps_project_escape_when_bare_package_sets_field() {
    let project = format!(
        "[rust.test.profile.package.dup]\nopt-level = 3\n\
         [rust.test.profile.package.\"dup@0.1.0\"]\nopt-level = \"project\"\n\
         {RUST_TARGET}"
    );
    let loaded = Setup::new(&[("fastgate.toml", &project)], &[])
        .load(&[], &[])
        .expect("loads");
    let prof = rust_profile(&loaded, "api");
    assert_eq!(
        prof.package["dup"].opt_level,
        Some(ProfileValue::Value(OptLevel::Level(3)))
    );
    assert_eq!(
        prof.package["dup@0.1.0"].opt_level,
        Some(ProfileValue::Project)
    );
}

#[test]
fn narrower_versioned_package_keeps_project_escape_over_broader_version_prefix() {
    let project = format!(
        "[rust.test.profile.package.\"dup@0.2\"]\nopt-level = 3\n\
         [rust.test.profile.package.\"dup@0.2.0\"]\nopt-level = \"project\"\n\
         {RUST_TARGET}"
    );
    let loaded = Setup::new(&[("fastgate.toml", &project)], &[])
        .load(&[], &[])
        .expect("loads");
    let prof = rust_profile(&loaded, "api");
    assert_eq!(
        prof.package["dup@0.2"].opt_level,
        Some(ProfileValue::Value(OptLevel::Level(3)))
    );
    assert_eq!(
        prof.package["dup@0.2.0"].opt_level,
        Some(ProfileValue::Project)
    );
}
