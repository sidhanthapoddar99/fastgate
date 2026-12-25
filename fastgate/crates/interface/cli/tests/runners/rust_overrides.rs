//! End-to-end fixture tests reading real `cargo -v` rustc invocations to verify per-crate
//! `[rust.test.profile]`, `.dependencies`, `.package.<name>`, `"project"` pass/group sharing,
//! `CARGO_INCREMENTAL`, `FG2037`, `FG2039`, and `[rust.lint]`/`[rust.typecheck]` check hints.

use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::recorder::{Recorder, crate_lines, flag_value, opt_level as opt_level_of};
use crate::common::{
    Sample, assert_reused, code, document, fixture, stderr, stdout, target, write,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const BASE_TARGETS: &str = "
[target.a]
runner = 'rust'
packages = ['own-a']
lib = true
cache-inputs = 'declared'

[target.b]
runner = 'rust'
packages = ['own-b']
lib = true
cache-inputs = 'declared'
";

struct OverrideWorkspace {
    sample: Sample,
    cargo: Recorder,
}

impl OverrideWorkspace {
    fn new(profiles: &str, project_extra: &str, global_extra: &str) -> Self {
        Self::with_crates(project_extra, global_extra, |root| {
            write(
                root,
                "Cargo.toml",
                &format!(
                    "[workspace]\nresolver = '3'\nmembers = ['own-a', 'own-b']\n\
                     exclude = ['dep', 'dup-v1', 'dup-v2', 'bdep', 'pm', 'pm-sub']\n{profiles}"
                ),
            );
            write_multi_crate_fixture(root);
        })
    }

    fn with_crates(
        project_extra: &str,
        global_extra: &str,
        write_crates: impl FnOnce(&Path),
    ) -> Self {
        let sample = Sample::new();
        let root = sample.dir.path();
        write(
            root,
            "fastgate.toml",
            &crate::common::bounded(format!("{project_extra}\n{BASE_TARGETS}")),
        );
        write_crates(root);
        generate_lockfile(root);
        crate::common::commit(root, "the workspace and its build profile");
        let cargo = Recorder::new();
        let workspace = Self { sample, cargo };
        workspace.set_global(global_extra);
        workspace
    }

    fn set_global(&self, global_extra: &str) {
        let config = format!("{}\n{global_extra}", fixture::DISK_RESERVE);
        write(self.sample.home.path(), "fastgate/fastgate.toml", &config);
    }

    fn run(&self, words: &[&str], env: &[(&str, &str)]) -> std::process::Output {
        self.sample
            .kept_command()
            .envs(self.cargo.env())
            .envs(env.iter().copied())
            .args(["run", "--json"])
            .args(words)
            .output()
            .expect("run fastgate")
    }

    fn run_ok(&self, words: &[&str], env: &[(&str, &str)]) -> Value {
        let (doc, exit) = document(&self.run(words, env));
        assert_eq!(exit, 0, "{doc}");
        doc
    }

    /// Checks that a run with `setting` reuses both stored passes.
    fn assert_reused_with(&self, setting: &str) {
        let doc = self.run_ok(&["--set", setting, "a", "b"], &[]);
        assert_reused(&doc, &["a", "b"]);
    }
}

fn debuginfo_of(line: &str) -> &str {
    flag_value(line, "debuginfo").unwrap_or("0")
}

fn write_multi_crate_fixture(root: &Path) {
    write(root, "own-a/build.rs", "fn main() { let _ = bdep::v(); }\n");
    write_crate(
        root,
        "own-a",
        "[dependencies]\ndep = { path = '../dep' }\ndup = { path = '../dup-v1' }\npm = { path = '../pm' }\n\
         [build-dependencies]\nbdep = { path = '../bdep' }\n",
        "pub fn val() -> u32 { dep::v() + dup::v() + pm::one!() }\n\
         #[test] fn ok() { assert_eq!(val(), 13); }\n",
    );
    write_crate(
        root,
        "own-b",
        "[dependencies]\ndup = { path = '../dup-v2' }\n",
        "pub fn val() -> u32 { dup::v() }\n#[test] fn ok() { assert_eq!(val(), 2); }\n",
    );
    write_crate(root, "dep", "", "pub fn v() -> u32 { 10 }\n");
    write(
        root,
        "dup-v1/Cargo.toml",
        "[package]\nname = 'dup'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(root, "dup-v1/src/lib.rs", "pub fn v() -> u32 { 1 }\n");
    write(
        root,
        "dup-v2/Cargo.toml",
        "[package]\nname = 'dup'\nversion = '0.2.0'\nedition = '2024'\n",
    );
    write(root, "dup-v2/src/lib.rs", "pub fn v() -> u32 { 2 }\n");
    write_crate(root, "bdep", "", "pub fn v() -> u32 { 9 }\n");
    write_crate(
        root,
        "pm-sub",
        "",
        "pub fn token() -> &'static str { \"2\" }\n",
    );
    write_crate(
        root,
        "pm",
        "[lib]\nproc-macro = true\n\
         [dependencies]\npm-sub = { path = '../pm-sub' }\n",
        "use proc_macro::TokenStream;\n\
         #[proc_macro]\npub fn one(_: TokenStream) -> TokenStream { pm_sub::token().parse().unwrap() }\n",
    );
}

#[test]
fn own_crate_opt_level_keeps_named_project_crate_and_wildcard_deps() {
    let ws = OverrideWorkspace::new(
        "[profile.dev.build-override]\nopt-level = 3\n\
         [profile.dev.package.'*']\nopt-level = 1\n\
         [profile.dev.package.'own-b:0.1.0']\nopt-level = 1\n",
        "",
        "[rust.test.profile]\nopt-level = 0\n",
    );
    ws.run_ok(&["a", "b"], &[]);
    let lines = ws.cargo.rustc_lines();
    for line in crate_lines(&lines, "own_a") {
        assert_eq!(opt_level_of(line), "0", "unnamed own-a: {line}");
    }
    for line in crate_lines(&lines, "own_b") {
        assert_eq!(opt_level_of(line), "1", "project-named own-b: {line}");
    }
    for line in crate_lines(&lines, "dep") {
        assert_eq!(opt_level_of(line), "1", "wildcard dep: {line}");
    }
    for host in ["bdep", "pm", "pm_sub"] {
        let found = crate_lines(&lines, host);
        assert!(!found.is_empty(), "expected rustc line for {host}");
        for line in found {
            // Project's own `"*"` sets 1, and fastgate's base opt-level = 0 must not lower them.
            assert_eq!(
                opt_level_of(line),
                "1",
                "host {host} kept at project *: {line}"
            );
        }
    }
}

#[test]
fn own_crate_opt_level_without_wildcard_leaves_deps_at_cargo_default() {
    let ws = OverrideWorkspace::new("", "", "[rust.test.profile]\nopt-level = 1\n");
    ws.run_ok(&["a"], &[]);
    let lines = ws.cargo.rustc_lines();
    for line in crate_lines(&lines, "own_a") {
        assert_eq!(opt_level_of(line), "1", "own-a: {line}");
    }
    let dep_lines = crate_lines(&lines, "dep");
    assert!(!dep_lines.is_empty());
    for line in dep_lines {
        assert_eq!(opt_level_of(line), "0", "dep must stay at 0: {line}");
    }
}

#[test]
fn dependencies_table_overrides_target_deps_and_preserves_build_override_and_proc_macros() {
    // Without a project `"*"` table, build-override = 3 stays 3 for build-only and proc-macro
    // crates (including transitive proc-macro deps), while target deps get 2 and cgu=4.
    let ws = OverrideWorkspace::new(
        "[profile.dev.build-override]\nopt-level = 3\n",
        "",
        "[rust.test.profile.dependencies]\nopt-level = 2\ncodegen-units = 4\n",
    );
    ws.run_ok(&["a", "b"], &[]);
    let lines = ws.cargo.rustc_lines();
    assert_crates_opt_and_cgu(&lines, &["dep", "dup"], "2", Some("4"));
    assert!(
        crate_lines(&lines, "dup")
            .iter()
            .any(|l| l.contains("dup-v1"))
            && crate_lines(&lines, "dup")
                .iter()
                .any(|l| l.contains("dup-v2")),
        "expected both dup versions: {lines:#?}"
    );
    assert_crates_opt_and_cgu(&lines, &["bdep", "pm", "pm_sub"], "3", None);
    assert_crates_opt_and_cgu(&lines, &["own_a", "own_b"], "0", None);
}

#[test]
fn dependencies_table_beats_project_wildcard_without_touching_host_deps() {
    let ws_star = OverrideWorkspace::new(
        "[profile.dev.package.'*']\nopt-level = 1\n",
        "",
        "[rust.test.profile.dependencies]\nopt-level = 2\n",
    );
    ws_star.run_ok(&["a", "b"], &[]);
    let star_lines = ws_star.cargo.rustc_lines();
    assert_crates_opt_and_cgu(&star_lines, &["dep", "dup"], "2", None);
    assert_crates_opt_and_cgu(&star_lines, &["bdep", "pm", "pm_sub"], "1", None);
}

fn assert_crates_opt_and_cgu(
    lines: &[String],
    crates: &[&str],
    expected_opt: &str,
    expected_cgu: Option<&str>,
) {
    for name in crates {
        let found = crate_lines(lines, name);
        assert!(!found.is_empty(), "expected rustc line for {name}");
        for line in found {
            assert_eq!(opt_level_of(line), expected_opt, "{name}: {line}");
            if let Some(cgu) = expected_cgu {
                assert_eq!(
                    flag_value(line, "codegen-units"),
                    Some(cgu),
                    "{name}: {line}"
                );
            }
        }
    }
}

#[test]
fn package_table_reuses_longer_selector_and_targets_one_or_both_versions() {
    let ws = OverrideWorkspace::new(
        "[profile.dev.package.'own-b:0.1.0']\nopt-level = 1\n",
        "[rust.test.profile.package.own-b]\nopt-level = 0\n\
         [rust.test.profile.package.'dup@0.1.0']\nopt-level = 2\n",
        "",
    );
    ws.run_ok(&["a", "b"], &[]);
    let lines = ws.cargo.rustc_lines();
    for line in crate_lines(&lines, "own_b") {
        assert_eq!(
            opt_level_of(line),
            "0",
            "own-b overridden via b:0.1.0: {line}"
        );
    }
    let dup_lines = crate_lines(&lines, "dup");
    let v1 = dup_lines
        .iter()
        .find(|l| l.contains("dup-v1"))
        .expect("dup-v1");
    let v2 = dup_lines
        .iter()
        .find(|l| l.contains("dup-v2"))
        .expect("dup-v2");
    assert_eq!(opt_level_of(v1), "2", "dup@0.1.0: {v1}");
    assert_eq!(opt_level_of(v2), "0", "dup@0.2.0 untouched: {v2}");
}

#[test]
fn global_debug_zero_reaches_own_deps_and_named_crates_alike() {
    let ws = OverrideWorkspace::new(
        "[profile.dev.build-override]\nopt-level = 3\ndebug = 2\n\
         [profile.dev.package.'*']\nopt-level = 1\ndebug = 2\n\
         [profile.dev.package.'own-b:0.1.0']\nopt-level = 1\ndebug = 2\n",
        "",
        "[rust.test.profile]\ndebug = 0\n",
    );
    ws.run_ok(&["a", "b"], &[]);
    let lines = ws.cargo.rustc_lines();
    for target_crate in ["own_a", "own_b", "dep", "dup"] {
        let found = crate_lines(&lines, target_crate);
        assert!(!found.is_empty(), "{target_crate}");
        for line in found {
            assert_eq!(debuginfo_of(line), "0", "{target_crate}: {line}");
        }
    }
    let bdep = crate_lines(&lines, "bdep");
    assert!(!bdep.is_empty());
    assert_eq!(opt_level_of(bdep[0]), "1");
}

fn new_cacheable_workspace(project_extra: &str, global_extra: &str) -> OverrideWorkspace {
    OverrideWorkspace::with_crates(project_extra, global_extra, |root| {
        write(
            root,
            "Cargo.toml",
            "[workspace]\nresolver = '3'\nmembers = ['own-a', 'own-b']\nexclude = ['dep']\n",
        );
        write_crate(
            root,
            "own-a",
            "[dependencies]\ndep = { path = '../dep' }\n",
            "pub fn val() -> u32 { dep::v() }\n#[test] fn ok() { assert_eq!(val(), 10); }\n",
        );
        write_crate(root, "own-b", "", "#[test] fn ok() { assert_eq!(2, 2); }\n");
        write_crate(root, "dep", "", "pub fn v() -> u32 { 10 }\n");
    })
}

fn collect_crate_flags(lines: &[String], crates: &[&str]) -> BTreeMap<String, Vec<String>> {
    crates
        .iter()
        .map(|&c| {
            let vals = crate_lines(lines, c)
                .into_iter()
                .map(|l| format!("opt={} dbg={}", opt_level_of(l), debuginfo_of(l)))
                .collect();
            (c.to_owned(), vals)
        })
        .collect()
}

fn find_files_with_extension(root: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            find_files_with_extension(&path, exts, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| exts.contains(&e))
        {
            out.push(path);
        }
    }
}

#[test]
fn builtin_debug_zero_strips_own_and_deps_without_split_debuginfo_work() {
    // Empty fastgate profile: built-in debug = 0 applies to own crates AND third-party deps,
    // even when Cargo.toml requests debug = 2 and split-debuginfo = "unpacked" / "packed".
    let ws = OverrideWorkspace::new(
        "[profile.dev]\nsplit-debuginfo = 'unpacked'\n\
         [profile.dev.package.'*']\nopt-level = 1\ndebug = 2\nsplit-debuginfo = 'unpacked'\n\
         [profile.dev.package.'own-b:0.1.0']\nopt-level = 1\ndebug = 2\n\
         [profile.test]\nsplit-debuginfo = 'packed'\n",
        "",
        "",
    );
    ws.run_ok(&["a", "b"], &[]);
    let lines = ws.cargo.rustc_lines();
    for target_crate in ["own_a", "own_b", "dep", "dup"] {
        let found = crate_lines(&lines, target_crate);
        assert!(!found.is_empty(), "expected rustc line for {target_crate}");
        for line in found {
            assert_eq!(debuginfo_of(line), "0", "{target_crate}: {line}");
            assert_eq!(
                flag_value(line, "split-debuginfo"),
                None,
                "built-in debug=0 must suppress split-debuginfo for {target_crate}: {line}"
            );
        }
    }
    assert_crates_opt_and_cgu(&lines, &["dep", "dup", "own_b"], "1", None);
    let mut split_files = Vec::new();
    find_files_with_extension(
        &ws.sample.dir.path().join("target"),
        &["dwo", "dwp"],
        &mut split_files,
    );
    let target_split_files: Vec<_> = split_files
        .into_iter()
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name.contains("own_a")
                || name.contains("own_b")
                || name.contains("dep")
                || name.contains("dup")
        })
        .collect();
    assert!(
        target_split_files.is_empty(),
        "expected zero .dwo/.dwp files for target crates and deps: {target_split_files:?}"
    );
}

#[test]
fn debug_project_matches_native_cargo_and_shares_pass_and_build_group() {
    // Run 1: explicit debug = "project" over built-in default (passes NO --config, keeps Cargo's
    // native debuginfo=2, and stores verified passes for `a` and `b`).
    let ws = new_cacheable_workspace("[rust.test.profile]\ndebug = \"project\"\n", "");
    let r1 = ws.run_ok(&["a", "b"], &[]);
    assert!(
        !ws.cargo.build().join("config.toml").exists(),
        "debug = project passes no --config"
    );
    let flags1 = collect_crate_flags(&ws.cargo.rustc_lines(), &["own_a", "own_b", "dep"]);
    assert!(
        flags1.values().flatten().all(|v| v.contains("dbg=2")),
        "expected Cargo's native debuginfo=2 under debug=project: {flags1:?}"
    );
    assert!(
        r1["targets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["rust_build"] == "group"),
        "{r1}"
    );

    // Run 2 (same checkout): projects take another setting from the global config now, so its pass is
    // a new one, although --set debug=project undoes global debug = 0. The next run reuses that pass.
    ws.set_global("[rust.test.profile]\ndebug = 0\n");
    let setting = "rust.test.profile.debug=project";
    let r2 = ws.run_ok(&["--set", setting, "a", "b"], &[]);
    for name in ["a", "b"] {
        let changed = &target(&r2, name)["cache"]["changed"];
        assert_eq!(*changed, serde_json::json!(["settings"]), "{r2}");
    }
    ws.assert_reused_with(setting);

    // Run 3 (fresh workspace): global debug = 0 + project debug = "project" builds identically
    // with no --config and shares a build group.
    let ws3 = new_cacheable_workspace(
        "[rust.test.profile]\ndebug = \"project\"\n",
        "[rust.test.profile]\ndebug = 0\n",
    );
    let r3 = ws3.run_ok(&["a", "b"], &[]);
    assert!(
        !ws3.cargo.build().join("config.toml").exists(),
        "debug = project must pass no --config"
    );
    assert!(
        r3["targets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["rust_build"] == "group"),
        "{r3}"
    );
    assert_eq!(
        flags1,
        collect_crate_flags(&ws3.cargo.rustc_lines(), &["own_a", "own_b", "dep"])
    );
}

#[test]
fn builtin_debug_zero_shares_stored_pass_with_explicit_debug_zero() {
    let ws = new_cacheable_workspace("", "");
    ws.run_ok(&["a", "b"], &[]);
    let flags = collect_crate_flags(&ws.cargo.rustc_lines(), &["own_a", "own_b", "dep"]);
    assert!(
        flags.values().flatten().all(|v| v.contains("dbg=0")),
        "expected built-in debug=0 on all crates: {flags:?}"
    );

    ws.assert_reused_with("rust.test.profile.debug=none");
}

#[test]
fn builtin_debug_zero_keeps_panic_location_and_drops_backtrace_line_numbers() {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(
        root,
        "fastgate.toml",
        &crate::common::bounded(
            "[target.fail]\nrunner = 'rust'\npackages = ['boom']\nlib = true\n\
         [target.fail.env]\nRUST_BACKTRACE = '1'\n",
        ),
    );
    write(
        root,
        "Cargo.toml",
        "[package]\nname = 'boom'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(
        root,
        "src/lib.rs",
        "#[inline(never)]\nfn inner_boom() {\n    panic!(\"boom from inner\");\n}\n\
         #[test]\nfn fails_with_backtrace() {\n    inner_boom();\n}\n",
    );
    fixture::lock(root, "boom");
    let home = sample.home.path().join("fastgate");
    let run_fail = |args: &[&str]| -> (String, String) {
        let (doc, exit) = fixture::run_json(root, &home, args, &[]);
        assert_ne!(exit, 0, "{doc}");
        let failures = doc["failures"].as_array().expect("failures");
        assert!(!failures.is_empty(), "{doc}");
        let loc = failures[0]["location"].as_str().unwrap_or("").to_owned();
        let log_path = failures[0]["log"].as_str().expect("failure log path");
        let log = fs::read_to_string(log_path).expect("read failure log");
        (loc, log)
    };

    // Before: debug = "project" keeps both the panic location and backtrace source lines.
    let (before_loc, before_log) = run_fail(&[
        "run",
        "--json",
        "--set",
        "rust.test.profile.debug=project",
        "fail",
    ]);
    assert!(before_loc.contains("src/lib.rs:3"), "{before_loc}");
    assert!(before_log.contains("stack backtrace:"), "{before_log}");
    assert!(before_log.contains("at ./src/lib.rs:"), "{before_log}");

    // After: built-in debug = 0 keeps the panic's own file:line, drops backtrace source lines.
    let (after_loc, after_log) = run_fail(&["run", "--json", "fail"]);
    assert!(after_loc.contains("src/lib.rs:3"), "{after_loc}");
    assert!(after_log.contains("boom from inner"), "{after_log}");
    assert!(after_log.contains("stack backtrace:"), "{after_log}");
    assert!(
        !after_log.contains("at ./src/lib.rs:"),
        "expected no backtrace source lines under built-in debug=0:\n{after_log}"
    );

    // One-run opt-back-in with line-tables-only restores backtrace source lines.
    let (_restored_loc, restored_log) = run_fail(&[
        "run",
        "--json",
        "--set",
        "rust.test.profile.debug=line-tables-only",
        "fail",
    ]);
    assert!(restored_log.contains("at ./src/lib.rs:"), "{restored_log}");
}

#[test]
fn incremental_false_sets_cargo_incremental_unless_target_env_sets_it() {
    let ws = OverrideWorkspace::new("", "", "[rust.test.profile]\nincremental = false\n");
    ws.run_ok(&["a"], &[("CARGO_INCREMENTAL", "1")]);
    let build = ws.cargo.build();
    assert_eq!(
        fs::read_to_string(build.join("cargo_incremental"))
            .unwrap()
            .trim(),
        "0",
        "fastgate incremental=false must beat inherited CARGO_INCREMENTAL=1"
    );

    // Target's own env wins over [rust.test.profile] incremental = false.
    let ws2 = OverrideWorkspace::new(
        "",
        "[target.a.env]\nCARGO_INCREMENTAL = \"1\"\n",
        "[rust.test.profile]\nincremental = false\n",
    );
    ws2.run_ok(&["a"], &[]);
    let build2 = ws2.cargo.build();
    assert_eq!(
        fs::read_to_string(build2.join("cargo_incremental"))
            .unwrap()
            .trim(),
        "1",
        "target env CARGO_INCREMENTAL must win"
    );
}

#[test]
fn unknown_package_in_project_or_local_fails_with_fg2039_while_global_is_ignored() {
    // Project typo -> FG2039 with suggestion.
    let ws_proj =
        OverrideWorkspace::new("", "[rust.test.profile.package.depp]\nopt-level = 0\n", "");
    let out = ws_proj.run(&["a"], &[]);
    assert_ne!(code(&out), 0, "{}", stdout(&out));
    let text = format!("{}{}", stdout(&out), stderr(&out));
    assert!(text.contains("FG2039"), "{text}");
    assert!(text.contains("did you mean `dep`"), "{text}");
    assert!(text.contains("fastgate.toml"), "{text}");

    // Local typo -> FG2039 pointing at fastgate.local.toml.
    let ws_local = OverrideWorkspace::new("", "", "");
    write(
        ws_local.sample.dir.path(),
        "fastgate.local.toml",
        "[rust.test.profile.package.unknown-xyz]\ndebug = 0\n",
    );
    let out = ws_local.run(&["a"], &[]);
    assert_ne!(code(&out), 0, "{}", stdout(&out));
    let text = format!("{}{}", stdout(&out), stderr(&out));
    assert!(text.contains("FG2039"), "{text}");
    assert!(text.contains("fastgate.local.toml"), "{text}");

    // Global unknown crate -> ignored, run passes.
    let ws_global = OverrideWorkspace::new(
        "",
        "",
        "[rust.test.profile.package.some-other-repo-crate]\nopt-level = 0\n",
    );
    ws_global.run_ok(&["a"], &[]);
}

/// Checkouts that build into one folder replace each other's programs. The check says so, and it is
/// no fault: the exit stays 0.
#[test]
fn check_names_a_cargo_target_folder_outside_the_checkout() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let manifest = "[package]\nname = 'unit'\nversion = '0.1.0'\nedition = '2024'\n";
    write(root, "Cargo.toml", manifest);
    write(root, "src/lib.rs", "");
    let elsewhere = sample.home.path().join("shared-target");
    let home = sample.home.path().join("home");
    let hints = |target_dir: &str| {
        let config = format!("[target.unit]\nrunner = 'rust'\n{target_dir}");
        write(root, "fastgate.toml", &crate::common::bounded(&config));
        let (doc, exit) = fixture::run_json(root, &home, &["check", "--json"], &[]);
        assert_eq!(exit, 0, "{doc}");
        let hints = doc["hints"].as_array().cloned().unwrap_or_default();
        let ours = |hint: &&Value| {
            let hint = hint.as_str().unwrap_or_default();
            hint.contains("outside this checkout")
        };
        hints.iter().filter(ours).cloned().collect::<Vec<_>>()
    };
    let found = hints(&format!("target-dir = '{}'\n", elsewhere.display()));
    let [hint] = &found[..] else {
        panic!("one hint: {found:?}")
    };
    let start = format!("target `unit` builds into `{}`", elsewhere.display());
    assert!(hint.as_str().unwrap().starts_with(&start), "{hint}");
    assert!(hints("target-dir = 'target/unit'\n").is_empty());
    assert!(hints("").is_empty(), "the default layout is quiet");
}

#[test]
fn check_warns_when_lint_and_typecheck_clippy_scope_options_differ() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let cfg_mismatch = "\
[rust.lint]
all-targets = true
[rust.typecheck]
all-targets = false
[target.lint-rust]
rung = 'lint'
runner = 'clippy'
version = '0.1.90'
reads = ['**/*.rs']
[target.types-rust]
rung = 'typecheck'
runner = 'clippy'
version = '0.1.90'
reads = ['**/*.rs']
";
    write(root, "fastgate.toml", &crate::common::bounded(cfg_mismatch));
    let home = sample.home.path().join("home");
    let (doc, exit) = fixture::run_json(root, &home, &["check", "--json"], &[]);
    assert_eq!(exit, 0, "{doc}");
    let hints = doc["hints"].as_array().expect("hints array");
    assert!(
        hints.iter().any(|h| h.as_str().is_some_and(
            |s| s.contains("`types-rust` runs its own Clippy beside lint unit `lint-rust`")
        )),
        "{doc}"
    );

    // When both agree (via [rust]), no mismatch hint appears.
    let cfg_same = "\
[rust]
all-targets = false
[target.lint-rust]
rung = 'lint'
runner = 'clippy'
version = '0.1.90'
reads = ['**/*.rs']
[target.types-rust]
rung = 'typecheck'
runner = 'clippy'
version = '0.1.90'
reads = ['**/*.rs']
";
    write(root, "fastgate.toml", &crate::common::bounded(cfg_same));
    let (doc2, exit2) = fixture::run_json(root, &home, &["check", "--json"], &[]);
    assert_eq!(exit2, 0, "{doc2}");
    let hints2 = doc2["hints"].as_array();
    assert!(
        hints2.is_none_or(|arr| !arr.iter().any(|h| h
            .as_str()
            .is_some_and(|s| s.contains("runs its own Clippy")))),
        "{doc2}"
    );
}
