//! `languages/rust.yaml`: how the tests are compiled, which settings it never takes, and what a
//! home may say of it.

use crate::config::common::rust_profile;
use crate::config::form::{Project, texts};
use fastgate_workspace::config::ShareBuilds::{Always, Auto, Never};
use fastgate_workspace::config::{DebugInfo, Loaded, OptLevel, ProfileValue, SplitDebuginfo};
use std::num::NonZeroU32;

const RUST: &str = ".fastgate/languages/rust.yaml";

/// One package with tests, and `text` as the project's word on Rust.
fn project(text: &str) -> Project {
    Project::new(&[
        (
            "Cargo.toml",
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        ("src/lib.rs", "#[test]\nfn works() {}\n"),
        (
            ".fastgate/boundaries/api.yaml",
            "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
             test: { unit: {} }\n",
        ),
        (RUST, text),
    ])
}

fn level(opt: u8) -> Option<ProfileValue<OptLevel>> {
    Some(ProfileValue::Value(OptLevel::Level(opt)))
}

/// Each could turn a red test green or change which code is compiled, so it belongs in Cargo.toml.
#[test]
fn a_setting_that_changes_what_is_tested_has_no_key() {
    for (text, key) in [
        ("debug-assertions: false", "profile.debug-assertions"),
        ("overflow-checks: false", "profile.overflow-checks"),
        ("panic: abort", "profile.panic"),
        ("lto: true", "profile.lto"),
        ("rpath: true", "profile.rpath"),
        ("strip: symbols", "profile.strip"),
        ("build-override: { opt-level: 2 }", "profile.build-override"),
        (
            "dependencies: { overflow-checks: false }",
            "profile.dependencies.overflow-checks",
        ),
        (
            "package: { api: { panic: abort } }",
            "profile.package.api.panic",
        ),
        ("features: [a]", "features"),
        ("cfg: [foo]", "cfg"),
        ("rustflags: [-C, lto]", "rustflags"),
        ("release: { opt-level: 3 }", "release"),
        ("lint: { deny: [warnings] }", "lint.deny"),
    ] {
        let in_profile = key.starts_with("profile.");
        let text = match in_profile {
            true => format!("profile:\n  {text}\n"),
            false => format!("{text}\n"),
        };
        let faults = project(&text).faults();
        let line = text.lines().count();
        let place = format!("{RUST}:{line}: unknown key `languages.rust.{key}`");
        assert!(
            faults.len() == 1 && faults[0].starts_with(&place),
            "{key}: {faults:?}"
        );
    }
}

#[test]
fn a_home_says_nothing_of_how_a_projects_code_is_compiled_or_linted() {
    for text in [
        "profile: { opt-level: 1 }\n",
        "profile: { overflow-checks: false }\n",
        "all-targets: false\n",
        "no-deps: false\n",
    ] {
        let faults = project("").home(&[("languages/rust.yaml", text)]).faults();
        let key = text.split(':').next().expect("a key");
        let says = format!(
            "/languages/rust.yaml:1: `{key}` can change a result, so it belongs in the project: {RUST}"
        );
        assert!(faults.len() == 1 && faults[0].contains(&says), "{faults:?}");
    }
}

#[test]
fn crate_named_like_a_setting_that_has_no_key_is_allowed_under_the_packages() {
    let text = "profile:\n  package:\n    panic: { opt-level: 0 }\n    strip: { debug: 0 }\n";
    let prof = rust_profile(&project(text).loaded(), "api.unit");
    assert_eq!(prof.package["panic"].opt_level, level(0));
    assert_eq!(
        prof.package["strip"].debug,
        Some(ProfileValue::Value(DebugInfo::Level(0)))
    );
}

#[test]
fn what_the_dependencies_say_wins_over_what_every_crate_has() {
    let text = "profile: { debug: 0, dependencies: { debug: project } }\n";
    let prof = rust_profile(&project(text).loaded(), "api.unit");
    assert_eq!(prof.debug, Some(DebugInfo::Level(0)));
    assert_eq!(prof.dependencies.debug, Some(ProfileValue::Project));
}

#[test]
fn a_bad_value_of_the_profile_names_the_allowed_ones() {
    for (line, found) in [
        ("opt-level: 9", "found integer `9`"),
        ("debug: bogus", "found the string `bogus`"),
        ("incremental: 1", "found integer `1`"),
    ] {
        let faults = project(&format!("profile:\n  {line}\n")).faults();
        let key = line.split(':').next().expect("a key");
        let place = format!("{RUST}:2: `languages.rust.profile.{key}`: expected \"project\"");
        assert!(
            faults.len() == 1 && faults[0].starts_with(&place) && faults[0].contains(found),
            "{line}: {faults:?}"
        );
    }
}

#[test]
fn set_reaches_every_part_of_the_profile() {
    let loaded: Loaded = project("")
        .set(&[
            "languages.rust.profile.codegen-units=8",
            "languages.rust.profile.split-debuginfo=unpacked",
            "languages.rust.profile.dependencies.opt-level=2",
            "languages.rust.profile.package.api.opt-level=1",
        ])
        .unwrap_or_else(|faults| panic!("{}", texts(&faults).join("\n")));
    let prof = rust_profile(&loaded, "api.unit");
    assert_eq!(prof.codegen_units, NonZeroU32::new(8));
    assert_eq!(prof.split_debuginfo, Some(SplitDebuginfo::Unpacked));
    assert_eq!(prof.dependencies.opt_level, level(2));
    assert_eq!(prof.package["api"].opt_level, level(1));
}

#[test]
fn a_narrower_version_of_a_package_keeps_the_projects_own_value() {
    for (wide, narrow) in [("dup", "dup@0.1.0"), ("dup@0.2", "dup@0.2.0")] {
        let text = format!(
            "profile:\n  package:\n    \"{wide}\": {{ opt-level: 3 }}\n    \
             \"{narrow}\": {{ opt-level: project }}\n"
        );
        let prof = rust_profile(&project(&text).loaded(), "api.unit");
        assert_eq!(prof.package[wide].opt_level, level(3));
        assert_eq!(prof.package[narrow].opt_level, Some(ProfileValue::Project));
    }
}

#[test]
fn share_builds_takes_a_word_or_a_flag_and_is_auto_when_no_file_sets_it() {
    for (line, want) in [
        ("", Auto),
        ("share-builds: auto", Auto),
        ("share-builds: true", Always),
        ("share-builds: false", Never),
    ] {
        let loaded = project(line).loaded();
        assert_eq!(loaded.config.rust.share_builds, want, "{line}");
        let home = project("").home(&[("languages/rust.yaml", line)]).loaded();
        assert_eq!(home.config.rust.share_builds, want, "{line} at home");
    }
    for (line, code, found) in [
        ("share-builds: always", "FG2013", "the string `always`"),
        ("share-builds: 1", "FG2011", "integer `1`"),
    ] {
        let faults = project(line).load().map(|_| ()).expect_err("refused");
        assert_eq!(faults.len(), 1, "{faults:#?}");
        let want = format!(
            "`languages.rust.share-builds`: expected \"auto\", true or false, found {found}"
        );
        assert_eq!((faults[0].code.id, &*faults[0].cause), (code, &*want));
    }
}

#[test]
fn only_a_project_can_allow_moving_its_test_programs() {
    for (setting, allowed) in [("", false), ("false", false), ("true", true)] {
        let line = if setting.is_empty() {
            String::new()
        } else {
            format!("ram-test-programs: {setting}\n")
        };
        assert_eq!(
            project(&line).loaded().config.rust.ram_test_programs,
            allowed
        );
    }
    let home = project("").home(&[("languages/rust.yaml", "ram-test-programs: true\n")]);
    assert!(home.load().is_err());
}
