//! End-to-end fixture tests reading real `cargo -v` rustc invocations to verify per-crate
//! `profile` with its `dependencies` and `package` tables, `project` pass/group sharing,
//! `CARGO_INCREMENTAL`, `FG2037`, `FG2039`, and the `check` hints about `lint` and `typecheck`.

use super::rust_pool::boundary;
use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::recorder::{Recorder, crate_lines, flag_value, opt_level as opt_level_of};
use crate::common::{Sample, assert_reused, code, document, fixture, stderr, stdout, write};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const LANGUAGE: &str = "languages/rust.yaml";
const A: &str = "a: { packages: [own-a], programs: [lib] }";
const B: &str = "b: { packages: [own-b], programs: [lib] }";
const BOTH: [&str; 2] = ["rust.a", "rust.b"];

struct OverrideWorkspace {
    sample: Sample,
    cargo: Recorder,
}

impl OverrideWorkspace {
    /// `profiles` stand in Cargo's manifest, and `profile` is the one of fastgate's own config.
    fn new(profiles: &str, profile: &str) -> Self {
        Self::with_crates(profile, |root| {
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

    fn with_crates(profile: &str, write_crates: impl FnOnce(&Path)) -> Self {
        let sample = Sample::with_config(&[
            ("boundaries/rust.yaml", &boundary(&format!("{A}\n{B}"))),
            (LANGUAGE, &format!("profile: {profile}\n")),
        ]);
        let root = sample.dir.path();
        write_crates(root);
        generate_lockfile(root);
        crate::common::commit(root, "the workspace and its build profile");
        let cargo = Recorder::new();
        Self { sample, cargo }
    }

    /// Gives this checkout alone a `profile`, over the one that is committed.
    fn set_local(&self, profile: &str) {
        let file = format!(".fastgate/local/{LANGUAGE}");
        self.sample.write(&file, &format!("profile: {profile}\n"));
    }

    fn run(&self, words: &[&str], env: &[(&str, &str)]) -> std::process::Output {
        self.sample
            .kept_command()
            .envs(self.cargo.env())
            .envs(env.iter().copied())
            .args(["run", "--only", "tests", "--json"])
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
        let doc = self.run_ok(&["--set", setting, BOTH[0], BOTH[1]], &[]);
        assert_reused(&doc, &BOTH);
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
        "{ opt-level: 0 }",
    );
    ws.run_ok(&BOTH, &[]);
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
    let ws = OverrideWorkspace::new("", "{ opt-level: 1 }");
    ws.run_ok(&["rust.a"], &[]);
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
        "{ dependencies: { opt-level: 2, codegen-units: 4 } }",
    );
    ws.run_ok(&BOTH, &[]);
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
        "{ dependencies: { opt-level: 2 } }",
    );
    ws_star.run_ok(&BOTH, &[]);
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
        "{ package: { own-b: { opt-level: 0 }, dup@0.1.0: { opt-level: 2 } } }",
    );
    ws.run_ok(&BOTH, &[]);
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
fn debug_zero_reaches_own_deps_and_named_crates_alike() {
    let ws = OverrideWorkspace::new(
        "[profile.dev.build-override]\nopt-level = 3\ndebug = 2\n\
         [profile.dev.package.'*']\nopt-level = 1\ndebug = 2\n\
         [profile.dev.package.'own-b:0.1.0']\nopt-level = 1\ndebug = 2\n",
        "{ debug: 0 }",
    );
    ws.run_ok(&BOTH, &[]);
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

fn new_cacheable_workspace(profile: &str) -> OverrideWorkspace {
    OverrideWorkspace::with_crates(profile, |root| {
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
        "{}",
    );
    ws.run_ok(&BOTH, &[]);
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
    let ws = new_cacheable_workspace("{ debug: project }");
    let r1 = ws.run_ok(&BOTH, &[]);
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

    // Run 2 (same checkout): `--set` undoes what the checkout's own file says, so the build is the
    // same one, and only the value counts.
    ws.set_local("{ debug: 0 }");
    ws.assert_reused_with("languages.rust.profile.debug=project");

    // Run 3 (fresh workspace): the checkout's own `project` over a committed 0 builds identically
    // with no --config and shares a build group.
    let ws3 = new_cacheable_workspace("{ debug: 0 }");
    ws3.set_local("{ debug: project }");
    let r3 = ws3.run_ok(&BOTH, &[]);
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

/// A setting that the config names counts for the pass, also where it says the normal value. The
/// build is the same one, so Cargo compiles nothing again.
#[test]
fn builtin_debug_zero_is_the_build_of_an_explicit_debug_zero() {
    let ws = new_cacheable_workspace("{}");
    ws.run_ok(&BOTH, &[]);
    let built = ws.cargo.rustc_lines();
    let flags = collect_crate_flags(&built, &["own_a", "own_b", "dep"]);
    assert!(
        flags.values().flatten().all(|v| v.contains("dbg=0")),
        "expected built-in debug=0 on all crates: {flags:?}"
    );

    let named = ["--set", "languages.rust.profile.debug=none"];
    let doc = ws.run_ok(&[named, BOTH].concat(), &[]);
    assert_eq!(ws.cargo.calls("build").len(), 2, "{doc}");
    assert_eq!(ws.cargo.rustc_lines(), built, "{doc}");
}

#[test]
fn builtin_debug_zero_keeps_panic_location_and_drops_backtrace_line_numbers() {
    let fail = "fail: { packages: [boom], programs: [lib], env: { RUST_BACKTRACE: '1' } }";
    let sample = Sample::with_config(&[("boundaries/rust.yaml", &boundary(fail))]);
    let root = sample.dir.path();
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
        "languages.rust.profile.debug=project",
        "rust.fail",
    ]);
    assert!(before_loc.contains("src/lib.rs:3"), "{before_loc}");
    assert!(before_log.contains("stack backtrace:"), "{before_log}");
    assert!(before_log.contains("at ./src/lib.rs:"), "{before_log}");

    // After: built-in debug = 0 keeps the panic's own file:line, drops backtrace source lines.
    let (after_loc, after_log) = run_fail(&["run", "--json", "rust.fail"]);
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
        "languages.rust.profile.debug=line-tables-only",
        "rust.fail",
    ]);
    assert!(restored_log.contains("at ./src/lib.rs:"), "{restored_log}");
}

#[test]
fn incremental_false_sets_cargo_incremental_unless_the_groups_env_sets_it() {
    let ws = OverrideWorkspace::new("", "{ incremental: false }");
    ws.run_ok(&["rust.a"], &[("CARGO_INCREMENTAL", "1")]);
    let build = ws.cargo.build();
    assert_eq!(
        fs::read_to_string(build.join("cargo_incremental"))
            .unwrap()
            .trim(),
        "0",
        "fastgate incremental=false must beat inherited CARGO_INCREMENTAL=1"
    );

    // The group's own env wins over it.
    let ws2 = OverrideWorkspace::new("", "{ incremental: false }");
    let own = "a: { packages: [own-a], programs: [lib], env: { CARGO_INCREMENTAL: '1' } }";
    let file = ".fastgate/boundaries/rust.yaml";
    ws2.sample.write(file, &boundary(&format!("{own}\n{B}")));
    ws2.run_ok(&["rust.a"], &[]);
    let build2 = ws2.cargo.build();
    assert_eq!(
        fs::read_to_string(build2.join("cargo_incremental"))
            .unwrap()
            .trim(),
        "1",
        "the group's CARGO_INCREMENTAL must win"
    );
}

#[test]
fn unknown_package_in_project_or_local_fails_with_fg2039() {
    // Project typo -> FG2039 with suggestion.
    let ws_proj = OverrideWorkspace::new("", "{ package: { depp: { opt-level: 0 } } }");
    let out = ws_proj.run(&["rust.a"], &[]);
    assert_ne!(code(&out), 0, "{}", stdout(&out));
    let text = format!("{}{}", stdout(&out), stderr(&out));
    assert!(text.contains("FG2039"), "{text}");
    assert!(text.contains("did you mean `dep`"), "{text}");
    assert!(text.contains(".fastgate/languages/rust.yaml"), "{text}");

    // Local typo -> FG2039 pointing at the checkout's own file.
    let ws_local = OverrideWorkspace::new("", "{}");
    ws_local.set_local("{ package: { unknown-xyz: { debug: 0 } } }");
    let out = ws_local.run(&["rust.a"], &[]);
    assert_ne!(code(&out), 0, "{}", stdout(&out));
    let text = format!("{}{}", stdout(&out), stderr(&out));
    assert!(text.contains("FG2039"), "{text}");
    let file = ".fastgate/local/languages/rust.yaml";
    assert!(text.contains(file), "{text}");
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
        let rust = boundary(&format!("unit: {{ {target_dir} }}"));
        sample.config(&[("boundaries/rust.yaml", &rust)]);
        let (doc, exit) = fixture::run_json(root, &home, &["check", "--json"], &[]);
        assert_eq!(exit, 0, "{doc}");
        let hints = doc["hints"].as_array().cloned().unwrap_or_default();
        let ours = |hint: &&Value| {
            let hint = hint.as_str().unwrap_or_default();
            hint.contains("outside this checkout")
        };
        hints.iter().filter(ours).cloned().collect::<Vec<_>>()
    };
    let found = hints(&format!("target-dir: {}", elsewhere.display()));
    let [hint] = &found[..] else {
        panic!("one hint: {found:?}")
    };
    let start = format!("target `rust.unit` builds into `{}`", elsewhere.display());
    assert!(hint.as_str().unwrap().starts_with(&start), "{hint}");
    assert!(hints("target-dir: target/unit").is_empty());
    assert!(hints("").is_empty(), "the default layout is quiet");
}

#[test]
fn check_warns_when_lint_and_typecheck_clippy_scope_options_differ() {
    let sample = Sample::new();
    let root = sample.dir.path();
    write_crate(root, "app", "", "");
    let rust = |checks: &str| {
        let rust = format!("language: rust\npaths: [app/**]\nformat: false\ntest: false\n{checks}");
        sample.config(&[("boundaries/rust.yaml", &rust)]);
    };
    rust("lint: { all-targets: true }\ntypecheck: { all-targets: false }\n");
    let home = sample.home.path().join("home");
    let (doc, exit) = fixture::run_json(root, &home, &["check", "--json"], &[]);
    assert_eq!(exit, 0, "{doc}");
    let hints = doc["hints"].as_array().expect("hints array");
    assert!(
        hints.iter().any(|h| h.as_str().is_some_and(
            |s| s.contains("`rust.typecheck` runs its own Clippy beside lint unit `rust.lint`")
        )),
        "{doc}"
    );

    // When both agree, no mismatch hint appears.
    rust("lint: { all-targets: false }\ntypecheck: { all-targets: false }\n");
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
