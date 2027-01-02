//! Every Clippy unit of a workspace builds in one folder, the one of the workspace's tests when that
//! suits, so what several builds need is compiled once. No finding may go missing for it, whichever
//! build comes first and whoever started it.

use super::{clippy_workspace, commit_workspace, lint_runs, lints, run_native_json_with};
use crate::common::{RUN_MEMORY, Sample, host_rustup_home};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const MEMBERS: &str =
    "[workspace]\nresolver = '3'\nmembers = ['macros', 'mathlib', 'leaf']\nexclude = ['outside']\n";
/// A finding of Clippy alone, and one of the compiler, which a test build has too and lets pass.
const FOUND: &str = "fn found(x: i32) -> i32 {\n    x + 0\n}\n";
const MACROS: &str = "#[proc_macro]\npub fn three(_: proc_macro::TokenStream) -> proc_macro::TokenStream {\n    \"3\".parse().unwrap()\n}\n";
const SCRIPT: &str = "fn main() {\n    let out = std::path::PathBuf::from(std::env::var(\"OUT_DIR\").unwrap());\n    std::fs::write(out.join(\"made.rs\"), \"pub const MADE: i32 = 4;\").unwrap();\n    println!(\"cargo::rerun-if-changed=build.rs\");\n}\n";
/// Its feature, which only `leaf` turns on, holds a finding of its own.
const MATHLIB: &str = "include!(concat!(env!(\"OUT_DIR\"), \"/made.rs\"));\npub fn sum() -> i32 {\n    MADE + outside::zero()\n}\n#[cfg(feature = \"extra\")]\npub fn extra(x: i32) -> i32 {\n    return x;\n}\n";
const LEAF: &str = "pub fn check() -> i32 {\n    mathlib::sum() + macros::three!()\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        assert_eq!(super::check(), 7);\n    }\n}\n";
/// Every finding of the workspace, by its file.
const ALL: [(&str, &str); 7] = [
    ("macros/src/lib.rs", "clippy::identity_op"),
    ("macros/src/lib.rs", "dead_code"),
    ("mathlib/build.rs", "clippy::identity_op"),
    ("mathlib/build.rs", "dead_code"),
    ("mathlib/src/lib.rs", "clippy::identity_op"),
    ("mathlib/src/lib.rs", "clippy::needless_return"),
    ("mathlib/src/lib.rs", "dead_code"),
];

/// The check `sources.unit`: the tests of the crates, or a command in their place.
pub(super) const RUST: &str = "test: { unit: {} }\n";
const COMMAND: &str = "test: false\ncustom: { unit: { type: test, run: ['true'], reads: [] } }\n";
pub(super) const LINT: [&str; 5] = ["run", "--only", "lint", "--delta", "HEAD~1"];
pub(super) const TESTS: [&str; 3] = ["run", "sources.unit", "--no-cache"];

/// A workspace with a proc macro, a crate with a build script and a feature, a crate that uses both
/// and has a test, and a crate outside it. `tests` is what the boundary says of its tests, and
/// `units` holds the settings of each lint.
pub(super) fn workspace(clean: bool, tests: &str, units: &[&str]) -> Sample {
    workspace_with("", clean, tests, units)
}

/// [`workspace`], where the boundary has `more` paths too.
fn workspace_with(more: &str, clean: bool, tests: &str, units: &[&str]) -> Sample {
    let sample = clippy_workspace("", "");
    let root = sample.dir.path();
    let manifest = |name: &str, more: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{more}")
    };
    let source = |text: &str| match clean {
        true => text.replace("    return x;\n", "    x\n"),
        false => format!("{text}{FOUND}"),
    };
    let mathlib = "[features]\nextra = []\n[dependencies]\noutside = { path = '../outside' }\n";
    let leaf = "[dependencies]\nmacros = { path = '../macros' }\nmathlib = { path = '../mathlib', features = ['extra'] }\n";
    for (file, text) in [
        ("Cargo.toml", MEMBERS.to_owned()),
        (
            "macros/Cargo.toml",
            manifest("macros", "[lib]\nproc-macro = true\n"),
        ),
        ("macros/src/lib.rs", source(MACROS)),
        ("mathlib/Cargo.toml", manifest("mathlib", mathlib)),
        ("mathlib/build.rs", source(SCRIPT)),
        ("mathlib/src/lib.rs", source(MATHLIB)),
        ("leaf/Cargo.toml", manifest("leaf", leaf)),
        ("leaf/src/lib.rs", LEAF.to_owned()),
        ("outside/Cargo.toml", manifest("outside", "")),
        (
            "outside/src/lib.rs",
            "pub fn zero() -> i32 {\n    0\n}\n".to_owned(),
        ),
    ] {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let boundary = format!(
        "paths: [clippy.toml, macros/**, mathlib/**, leaf/**, 'Cargo*', \
         rust-toolchain.toml, .gitignore{more}]\nlanguage: rust\nroot: .\ntypecheck: false\n\
         format: false\n{}{tests}",
        lint_runs(units)
    );
    sample.config(&[("boundaries/sources.yaml", &boundary)]);
    sample.machine("cpu=2 memory=8GiB");
    commit_workspace(root);
    sample
}

/// Runs fastgate with room for a Rust case.
fn run(sample: &Sample, args: &[&str]) -> (i32, Value) {
    run_native_json_with(sample, args, &[RUN_MEMORY])
}

/// What a person types in the workspace, in the shell that also starts fastgate. A sample's fastgate
/// gets no `CI`, and Cargo builds without incremental state when that is set, which is another build.
fn by_hand(sample: &Sample, args: &[&str]) {
    let out = std::process::Command::new("cargo")
        .args(args)
        .env("RUSTUP_HOME", host_rustup_home())
        .env_remove("CI")
        .env_remove("CARGO_INCREMENTAL")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .current_dir(sample.dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The findings of one unit, by file and rule.
fn found(unit: &Value) -> BTreeSet<(&str, &str)> {
    let findings = unit["findings"].as_array().unwrap().iter();
    let named = findings.filter_map(|one| Some((one["file"].as_str()?, one["rule"].as_str()?)));
    named.collect()
}

fn of(files: &[&str]) -> BTreeSet<(&'static str, &'static str)> {
    let wanted = |(file, _): &&(&str, &str)| files.iter().any(|name| file.starts_with(name));
    ALL.iter().filter(wanted).copied().collect()
}

/// Every file below `dir` whose name starts with `name` and that ends with `end`.
fn files(dir: &Path, name: &str, end: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, file) = (entry.path(), entry.file_name());
        let file = file.to_string_lossy();
        if entry.file_type().unwrap().is_dir() {
            found.extend(files(&path, name, end));
        } else if file.starts_with(name) && file.ends_with(end) {
            found.push(path);
        }
    }
    found
}

/// How many times Clippy checked the crate outside the workspace, in the checkout and in the home.
pub(super) fn outside_checked(sample: &Sample) -> (usize, usize) {
    let count = |dir: &Path| {
        let all = files(dir, "liboutside-", ".rmeta");
        let names: BTreeSet<_> = all.iter().filter_map(|path| path.file_name()).collect();
        // A test build leaves the library beside its metadata, and a check has metadata alone.
        let checked = |name: &&&std::ffi::OsStr| {
            let library = Path::new(name).with_extension("rlib");
            files(dir, &library.to_string_lossy(), ".rlib").is_empty()
        };
        names.iter().filter(checked).count()
    };
    (count(sample.dir.path()), count(sample.home.path()))
}

/// Mise names the toolchain by its release alone. Cargo finds no toolchain folder of that name, and
/// then leaves out the file by which a build folder is known.
#[test]
fn a_cold_checkout_passes_under_a_short_toolchain_name() {
    let sample = workspace(true, RUST, &[""]);
    let channel = fs::read_to_string(sample.dir.path().join("rust-toolchain.toml")).unwrap();
    let release = channel.split('"').nth(1).unwrap();
    let env = [RUN_MEMORY, ("RUSTUP_TOOLCHAIN", release)];
    let (rc, doc) = run_native_json_with(&sample, &LINT, &env);
    assert_eq!(rc, 0, "{doc}");
    assert_eq!(outside_checked(&sample), (1, 0));
    assert!(sample.dir.path().join("target/.rustc_info.json").is_file());
}

/// Cargo runs a build script again for other profile values, and C code takes long to build. The
/// tests' build has values of its own, so Clippy builds what compiles C, and all below it, with them.
#[test]
fn c_code_that_clippy_and_the_tests_need_is_built_once() {
    let sample = workspace(true, RUST, &[""]);
    let root = sample.dir.path();
    let script = "fn main() {\n    println!(\"cargo::rerun-if-changed=build.rs\");\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    std::fs::write(out + \"/ran.txt\", std::env::var(\"DEBUG\").unwrap()).unwrap();\n}\n";
    // A crate of a registry whose build script needs `cc`, which needs one with a script of its own.
    let registry =
        "[source.crates-io]\nreplace-with = 'here'\n[source.here]\ndirectory = 'outside/vendor'\n";
    fs::create_dir(root.join(".cargo")).unwrap();
    fs::write(root.join(".cargo/config.toml"), registry).unwrap();
    for (name, needs) in [
        ("native", "[build-dependencies]\ncc = '0.1'\n"),
        ("cc", "[dependencies]\nlibc = '0.1'\n"),
        ("libc", ""),
    ] {
        let folder = root.join("outside/vendor").join(name);
        fs::create_dir_all(folder.join("src")).unwrap();
        let manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{needs}");
        fs::write(folder.join("Cargo.toml"), manifest).unwrap();
        fs::write(folder.join(".cargo-checksum.json"), "{\"files\":{}}").unwrap();
        fs::write(folder.join("src/lib.rs"), "").unwrap();
        if name != "cc" {
            fs::write(folder.join("build.rs"), script).unwrap();
        }
    }
    let outside = root.join("outside/Cargo.toml");
    let needs = "[dependencies]\nnative = '0.1'\n";
    fs::write(&outside, fs::read_to_string(&outside).unwrap() + needs).unwrap();
    let native = root.join("target/debug/build/native");
    // Whatever debug level the project sets, and where: the tests are built without one.
    for (at, (manifest, variable)) in [
        ("", None),
        ("[profile.dev]\ndebug = 1\n", None),
        ("[profile.test]\ndebug = 1\n", None),
        ("[profile.dev.package.native]\ndebug = 1\n", None),
        ("[profile.dev.package.'*']\ndebug = 1\n", None),
        ("# one\n", Some(("CARGO_PROFILE_DEV_DEBUG", "1"))),
        ("# two\n", Some(("CARGO_PROFILE_TEST_DEBUG", "1"))),
    ]
    .into_iter()
    .enumerate()
    {
        fs::write(root.join("Cargo.toml"), format!("{MEMBERS}{manifest}")).unwrap();
        commit_workspace(root);
        let env: Vec<_> = [RUN_MEMORY].into_iter().chain(variable).collect();
        let gate = if at % 2 == 0 {
            [&LINT[..], &TESTS]
        } else {
            [&TESTS[..], &LINT]
        };
        for args in gate {
            let (rc, doc) = run_native_json_with(&sample, args, &env);
            assert_eq!(rc, 0, "{manifest} {variable:?}: {doc}");
        }
        let ran = files(&native, "ran", ".txt");
        assert_eq!(ran.len(), 1, "{manifest} {variable:?}: {ran:?}");
        assert_eq!(fs::read_to_string(&ran[0]).unwrap(), "false");
    }
}

#[test]
fn every_finding_shows_whichever_of_clippy_and_the_tests_builds_first() {
    for tests_first in [false, true] {
        let sample = workspace(false, RUST, &[""]);
        let tests = || {
            let (rc, doc) = run(&sample, &TESTS);
            assert_eq!(rc, 0, "tests first {tests_first}: {doc}");
            assert!(doc["targets"][0]["stale_build_guard"].is_null(), "{doc}");
        };
        if tests_first {
            tests();
        }
        // The second look finds everything built.
        for _ in 0..2 {
            let (rc, doc) = run(&sample, &LINT);
            assert_eq!(rc, 1, "tests first {tests_first}: {doc}");
            let unit = &doc["targets"][0];
            assert_eq!(found(unit), ALL.into(), "tests first {tests_first}: {doc}");
            assert!(unit["stale_build_guard"].is_null(), "{doc}");
            tests();
        }
        assert_eq!(outside_checked(&sample), (1, 0));
    }
}

/// Cargo lets one build at a time into a folder, so a unit that names its system has one for itself,
/// inside the folder of the tests.
#[test]
fn a_unit_for_a_named_system_builds_beside_the_others_and_misses_nothing() {
    let host = super::host_triple(&clippy_workspace("", ""));
    let named = format!("platform: {host}");
    for (clean, units) in [(false, &["", &named][..]), (true, &[&named])] {
        let sample = workspace(clean, RUST, units);
        let root = sample.dir.path();
        let (rc, doc) = run(&sample, &LINT);
        assert_eq!(rc, i32::from(!clean), "{doc}");
        for unit in doc["targets"].as_array().unwrap() {
            let wanted = if clean { BTreeSet::new() } else { ALL.into() };
            assert_eq!(found(unit), wanted, "{doc}");
        }
        assert_eq!(outside_checked(&sample), (units.len(), 0));
        assert!(root.join(format!("target/for-{host}/{host}")).is_dir());
        assert!(!root.join("target").join(&host).exists());
        // An unchanged tree answers from its pass, so the folder counts as no input.
        if clean {
            let (rc, doc) = run(&sample, &LINT);
            assert_eq!(rc, 0, "{doc}");
            assert!(doc["targets"][0]["reused"].is_object(), "{doc}");
        }
    }
}

/// Clippy with `--no-deps` skips a crate that nobody asked for, and Cargo keeps that build.
#[test]
fn a_clippy_call_that_a_person_typed_hides_no_finding() {
    let sample = workspace(false, RUST, &[""]);
    by_hand(
        &sample,
        &["clippy", "--no-deps", "--all-targets", "-p", "leaf"],
    );
    let (rc, doc) = run(&sample, &LINT);
    assert_eq!(rc, 1, "{doc}");
    assert_eq!(found(&doc["targets"][0]), ALL.into(), "{doc}");
    assert_eq!(outside_checked(&sample), (1, 0));
}

/// A test profile without debug assertions gives the tests other code than Clippy looks at. Cargo keeps
/// the two builds apart in the one folder, so neither may answer for the other.
#[test]
fn a_test_profile_of_its_own_hides_no_finding_and_keeps_its_settings() {
    for tests_first in [false, true] {
        let sample = workspace(true, RUST, &[""]);
        let root = sample.dir.path();
        let add = |file: &str, more: &str| {
            let text = fs::read_to_string(root.join(file)).unwrap();
            fs::write(root.join(file), text + more).unwrap();
        };
        add("Cargo.toml", "\n[profile.test]\ndebug-assertions = false\n");
        add(
            "mathlib/src/lib.rs",
            "#[cfg(debug_assertions)]\npub fn checked(x: i32) -> i32 {\n    return x;\n}\npub fn asserts() -> bool {\n    cfg!(debug_assertions)\n}\n",
        );
        // It passes only on a library that was built with the test profile.
        add(
            "leaf/src/lib.rs",
            "#[cfg(test)]\nmod profile {\n    #[test]\n    fn has_no_debug_assertions() {\n        assert!(!mathlib::asserts());\n    }\n}\n",
        );
        commit_workspace(root);
        let tests = || {
            let (rc, doc) = run(&sample, &TESTS);
            assert_eq!(rc, 0, "tests first {tests_first}: {doc}");
            assert_eq!(doc["cases"]["passed"], 2, "{doc}");
        };
        if tests_first {
            tests();
        }
        // The second look finds everything built.
        for _ in 0..2 {
            let (rc, doc) = run(&sample, &LINT);
            assert_eq!(rc, 1, "tests first {tests_first}: {doc}");
            let hidden = [("mathlib/src/lib.rs", "clippy::needless_return")];
            assert_eq!(found(&doc["targets"][0]), hidden.into(), "{doc}");
            tests();
        }
        // Clippy's check and the tests' library both lie in the checkout's folder, so they did share one.
        assert_eq!(outside_checked(&sample), (1, 0));
        let library = |dir: &Path| files(dir, "liboutside-", ".rlib").len();
        assert!(library(&root.join("target")) > 0);
        assert_eq!(library(sample.home.path()), 0);
    }
}

#[test]
fn units_of_different_packages_share_a_folder_and_each_shows_its_own_findings() {
    let [leaf, macros, mathlib] =
        ["leaf", "macros", "mathlib"].map(|name| format!("flags: ['--package={name}']"));
    let mut own_mathlib = of(&["mathlib"]);
    // Alone, `mathlib` has no `extra`.
    own_mathlib.remove(&("mathlib/src/lib.rs", "clippy::needless_return"));
    // The compiler warns about a dependency too. Clippy's own rules look only at what was asked for.
    let mut of_dependencies: BTreeSet<_> = ALL.into();
    of_dependencies.retain(|(_, rule)| *rule == "dead_code");
    let expected = [of_dependencies, of(&["macros"]), own_mathlib, ALL.into()];
    for (rust, places) in [(RUST, (1, 0)), (COMMAND, (0, 1))] {
        // A boundary that holds every package names none to Clippy, so each flag has the word alone.
        let all = ", outside/**";
        let sample = workspace_with(all, false, rust, &[&leaf, &macros, &mathlib, ""]);
        for _ in 0..2 {
            let (rc, doc) = run(&sample, &LINT);
            assert_eq!(rc, 1, "{doc}");
            for (unit, expected) in doc["targets"].as_array().unwrap().iter().zip(&expected) {
                assert_eq!(&found(unit), expected, "{unit}");
            }
        }
        assert_eq!(outside_checked(&sample), places, "{rust}");
    }
}

/// Clippy never runs through the project's wrapper, so one that fails does no harm. Cargo then leaves
/// no marker in the folder it builds in, so Clippy does not take the one of the tests.
#[test]
fn a_wrapper_of_the_compiler_keeps_clippy_out_of_the_tests_folder() {
    let sample = workspace(true, RUST, &[""]);
    let root = sample.dir.path();
    fs::create_dir(root.join(".cargo")).unwrap();
    let wrapper = "[build]\nrustc-wrapper = \"false\"\n";
    fs::write(root.join(".cargo/config.toml"), wrapper).unwrap();
    crate::common::commit(root, "a wrapper");
    let (rc, doc) = run(&sample, &LINT);
    assert_eq!(rc, 0, "{}", doc["diagnostics"]);
    assert_eq!(lints(&doc)[0].0, "passed", "{doc}");
    assert_eq!(outside_checked(&sample), (0, 1));
    assert!(!root.join("target").exists());
}

/// Clippy names a config that it read to Cargo, and never one that was not there yet.
#[test]
fn a_new_clippy_config_is_never_answered_by_an_older_build() {
    for rust in [RUST, COMMAND] {
        let sample = workspace(true, rust, &[""]);
        let config = sample.dir.path().join("clippy.toml");
        if rust == RUST {
            // In a cold checkout, Clippy makes the folder of the tests, and what it writes there is
            // no input that moved. So an unchanged tree answers from its pass.
            let (rc, doc) = run(&sample, &LINT);
            assert_eq!(rc, 0, "{doc}");
            assert_eq!(outside_checked(&sample), (1, 0));
            let (rc, doc) = run(&sample, &LINT);
            assert_eq!(rc, 0, "{doc}");
            assert!(doc["targets"][0]["reused"].is_object(), "{doc}");
        }
        for strict in [false, true, false] {
            if strict {
                fs::write(&config, "too-many-arguments-threshold = 0\n").unwrap();
            } else {
                let _ = fs::remove_file(&config);
            }
            let (rc, doc) = run(&sample, &LINT);
            assert_eq!(rc, i32::from(strict), "{doc}");
            let rule = ("mathlib/src/lib.rs", "clippy::too_many_arguments");
            assert_eq!(found(&doc["targets"][0]).contains(&rule), strict, "{doc}");
        }
    }
}

/// A Clippy that starts Cargo in another way than fastgate knows is no evidence.
#[test]
fn the_stand_in_for_cargo_refuses_another_driver() {
    let folder = tempfile::tempdir().unwrap();
    let (link, driver) = (folder.path().join("link"), folder.path().join("driver"));
    fastgate_base::fs::link::symlink(&driver, &link).unwrap();
    for (word, given) in [("check", Some("/other")), ("build", None), ("check", None)] {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_fastgate"));
        command.arg(word).env("FASTGATE_CLIPPY_DRIVER", &link);
        command.env_remove("RUSTC_WORKSPACE_WRAPPER");
        if let Some(given) = given {
            command.env("RUSTC_WORKSPACE_WRAPPER", given);
        } else if word == "build" {
            command.env("RUSTC_WORKSPACE_WRAPPER", &driver);
        }
        let out = command.output().unwrap();
        assert!(!out.status.success(), "{word} {given:?}");
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(
            said.starts_with("error: this Clippy does not start Cargo"),
            "{said}"
        );
    }
}

/// What a build script writes during the check is no source that moved, also when a finding is in it.
#[test]
fn a_finding_in_a_file_that_a_build_script_wrote_is_a_finding() {
    let sample = workspace(true, RUST, &[""]);
    let script = sample.dir.path().join("mathlib/build.rs");
    for (more, rule) in [("fn left() {}", Some("dead_code")), ("fn left( {}", None)] {
        let text = SCRIPT.replace("= 4;", &format!("= 4; {more}"));
        fs::write(&script, text).unwrap();
        let (rc, doc) = run(&sample, &LINT);
        assert_eq!(rc, 1, "{doc}");
        let findings = doc["targets"][0]["findings"].as_array().unwrap();
        let there = findings.iter().any(|one| {
            let file = one["file"].as_str().unwrap_or_default();
            file.ends_with("/out/made.rs") && (rule.is_none() || one["rule"].as_str() == rule)
        });
        assert!(there, "{doc}");
    }
}

/// Clippy tells Cargo nothing of a config that is not there, so what it builds while the config is
/// away must not answer once the config is back, whether the file went or a folder above it.
#[cfg(unix)]
#[test]
fn a_config_that_was_away_during_a_check_counts_again_when_it_is_back() {
    for (folder, fallback) in [(false, false), (true, false), (true, true)] {
        let sample = workspace(true, RUST, &[""]);
        let root = sample.dir.path();
        let aside = tempfile::tempdir().unwrap();
        let (rules, held) = (aside.path().join("rules"), aside.path().join("held"));
        fs::create_dir(&rules).unwrap();
        let config = rules.join("clippy.toml");
        fs::write(&config, "too-many-arguments-threshold = 0\n").unwrap();
        let moved = if folder { &rules } else { &config };
        // The variable that is there already wins over the one in Cargo's config.
        if fallback {
            fs::create_dir_all(root.join(".cargo")).unwrap();
            fs::create_dir(aside.path().join("fallback")).unwrap();
            let folder = aside.path().join("fallback");
            let named = format!("[env]\nCLIPPY_CONF_DIR = {folder:?}\n");
            fs::write(root.join(".cargo/config.toml"), named).unwrap();
        }
        // One crate is Clippy's to check, and the build script of the crate below it runs after
        // fastgate chose the driver's path and before Clippy.
        let away = format!(
            "fn main() {{\n    std::fs::rename({moved:?}, {held:?}).unwrap();\n    let _ = std::fs::create_dir({rules:?});\n}}\n"
        );
        fs::write(root.join("outside/build.rs"), away).unwrap();
        let members = MEMBERS.replace("'macros', 'mathlib', 'leaf'", "'mathlib'");
        fs::write(root.join("Cargo.toml"), members).unwrap();
        fs::remove_file(root.join("mathlib/build.rs")).unwrap();
        let source = "pub fn sum(x: i32) -> i32 {\n    x + outside::zero()\n}\n";
        fs::write(root.join("mathlib/src/lib.rs"), source).unwrap();
        let env = [RUN_MEMORY, ("CLIPPY_CONF_DIR", rules.to_str().unwrap())];
        let (rc, doc) = run_native_json_with(&sample, &LINT, &env);
        assert_eq!(rc, 3, "{doc}");
        if folder {
            fs::remove_dir(&rules).unwrap();
        }
        fs::rename(&held, moved).unwrap();
        for _ in 0..2 {
            let (rc, doc) = run_native_json_with(&sample, &LINT, &env);
            assert_eq!(rc, 1, "{folder} {fallback} {doc}");
            let rule = ("mathlib/src/lib.rs", "clippy::too_many_arguments");
            assert!(found(&doc["targets"][0]).contains(&rule), "{doc}");
        }
    }
}

/// With `no-deps = false`, Clippy also lints the crates of the workspace below the one it is asked
/// for, each with its own config.
#[test]
fn a_new_config_counts_for_a_crate_that_is_linted_as_a_dependency() {
    let sample = workspace(
        true,
        COMMAND,
        &["no-deps: false, flags: ['--package=leaf']"],
    );
    let (rc, doc) = run(&sample, &LINT);
    assert_eq!(rc, 0, "{doc}");
    let config = sample.dir.path().join("mathlib/clippy.toml");
    fs::write(&config, "too-many-arguments-threshold = 0\n").unwrap();
    let (rc, doc) = run(&sample, &LINT);
    assert_eq!(rc, 1, "{doc}");
    let rule = ("mathlib/src/lib.rs", "clippy::too_many_arguments");
    assert!(found(&doc["targets"][0]).contains(&rule), "{doc}");
    fs::remove_file(&config).unwrap();

    let script = SCRIPT.replace(
        "fn main() {\n",
        "fn main() {\n    println!(\"cargo::rustc-env=CLIPPY_CONF_DIR=/\");\n",
    );
    fs::write(sample.dir.path().join("mathlib/build.rs"), script).unwrap();
    let (rc, doc) = run(&sample, &LINT);
    assert_eq!(rc, 3, "{doc}");
}
