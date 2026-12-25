//! What a target's key holds of its runner, effective settings and environment.

mod action;

pub(super) use action::action;

use fastgate_base::env::{
    CASE_LEASE_ENV, JUNIT_ENV, LEASE_ENV, LEASE_ENV_NAMES, RUN_DIR_ENV, TEMP_CONTROL_ENV,
};
use fastgate_workspace::config::keys::target::RunIgnored;
use fastgate_workspace::config::{
    EffectiveSettings, Loaded, Names, ROOT_WORD, Run, RunKind, RunSettings, RustBuild, RustGroup,
    RustShare, RustTargets, RustTest,
};
use serde::Serialize;
use std::{collections::BTreeMap, ffi::OsString, path::Path};

/// Canonical bytes of `run`'s effective settings for the verdict key's `settings` part. Where the
/// config counts by its values, they hold every setting that `target` uses, and no limit, which can
/// stop a check and never makes it pass.
pub(super) fn settings(loaded: &Loaded, target: &str, run: &Run) -> Vec<u8> {
    let Some(counted) = loaded.counted(target) else {
        return run.settings.key_bytes();
    };
    let without_limits = EffectiveSettings {
        run: RunSettings::default(),
        ..run.settings.clone()
    };
    let mut bytes = without_limits.key_bytes();
    bytes.push(0);
    bytes.extend_from_slice(counted.as_bytes());
    bytes
}

/// Which build a key names for a target that takes its group's build only when the folder holds it.
/// Nobody knows before the run which of the two that will be, and a feature of another member can
/// make the difference between a pass and a failure, so each has a key of its own.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Built {
    /// The target's own packages, as it declares them. Every run asks for this pass.
    Alone,
    /// The whole group, whose pass answers a run that builds the group for certain, and one of the
    /// checkout that made it.
    Group,
    /// Not said, for what speaks of each build alike.
    Any,
}

impl Built {
    /// Whether every run of the target makes the group's build, which its one key then names.
    pub(super) fn only_grouped(run: &Run) -> bool {
        matches!(&run.kind, RunKind::Rust(rust) if rust.build.group.is_some()) && !Self::either(run)
    }

    /// Whether the build folder decides which of the two a run of the target makes.
    pub(super) fn either(run: &Run) -> bool {
        let RunKind::Rust(rust) = &run.kind else {
            return false;
        };
        let group = rust.build.group.as_ref();
        group.is_some_and(|group| group.either())
    }
}

/// Structural identity of a Rust test target, serialized deterministically without `Debug`.
/// Excludes `build.settings` and `threads` because those enter the verdict key via `settings`.
#[derive(Serialize)]
struct RustAction<'a> {
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    case_prefixes: &'a [String],
    case_wrap: &'a [String],
    doc_only: bool,
    features: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    filter: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<RustGroupAction<'a>>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    flags: &'a [String],
    manifest: &'a str,
    manifest_declared: &'a Path,
    #[serde(skip_serializing_if = "Names::is_empty")]
    names: &'a Names,
    packages: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<&'a str>,
    run_ignored: RunIgnored,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_dir: Option<&'a str>,
    targets: &'a RustTargets,
}

#[derive(Serialize)]
struct RustGroupAction<'a> {
    features: &'a [String],
    members: &'a [String],
    packages: &'a [String],
    shares: &'a [RustShare],
    targets: &'a RustTargets,
}

impl<'a> From<&'a RustGroup> for RustGroupAction<'a> {
    fn from(group: &'a RustGroup) -> Self {
        let RustGroup {
            members,
            packages,
            features,
            targets,
            shares,
            // Every member's own settings are equal to these, and they are in its `settings` part.
            build_settings: _,
            // Both decide whether the key names the group at all, and the pass says which build it
            // came from.
            guest: _,
            only_held: _,
            // A guest's own share is the target's own settings, and the build is the same with it.
            guests: _,
        } = group;
        Self {
            features,
            members,
            packages,
            shares,
            targets,
        }
    }
}

/// Takes each struct apart by name, so a field added later does not compile until it enters the key
/// here or is left out with its reason. The group stands in it when `built` says that its build
/// makes the target's tests.
fn rust_action_json(rust: &RustTest, built: Built) -> String {
    let RustTest {
        build,
        doc_only,
        case_wrap,
        filter,
        case_prefixes,
        names,
        flags,
        run_ignored,
        // In the key's `settings` part.
        parallel: _,
        // It chooses the packages of a run over a change, and the key names those. What they prove
        // does not depend on who chose them.
        data_readers: _,
    } = rust;
    let RustBuild {
        manifest,
        manifest_declared,
        packages,
        features,
        target_dir,
        profile,
        targets,
        group,
        // In the key's `settings` part.
        settings: _,
    } = build;
    let payload = RustAction {
        case_prefixes,
        case_wrap,
        doc_only: *doc_only,
        features,
        filter: filter.as_deref(),
        flags,
        names,
        group: group
            .as_deref()
            .filter(|group| match built {
                Built::Alone => !group.either(),
                Built::Group => true,
                Built::Any => false,
            })
            .map(RustGroupAction::from),
        manifest,
        manifest_declared,
        packages,
        profile: profile.as_deref(),
        run_ignored: *run_ignored,
        target_dir: target_dir.as_deref(),
        targets,
    };
    action::typed(&payload)
}

/// The environment a key holds: everything the target sees, except the names that differ between
/// two runs of the same files. Those are the run's own folders and lease, the machine's grant,
/// which only says how wide the target may run, so a pass made on an idle machine matches on a
/// busy one, and the shell's record of the last folder and command. A name of the grant that the
/// target's `own` settings give is the target's, so the key holds it as they write it: the launch
/// lowers it to the grant, which no other process knows.
pub(super) fn effective_environment(
    environment: &BTreeMap<String, String>,
    own: &BTreeMap<String, String>,
) -> Vec<(OsString, OsString)> {
    effective_environment_with(environment, own, crate::process::metered_tmpdir())
}

/// `environment` as the key of `target` holds it: a variable whose config text names `{root}` keeps
/// that text, so the path of the checkout, wherever it stands in the value, keeps no other
/// worktree from the pass. A value that fastgate changed since stays as the target gets it.
pub(super) fn written_environment(
    loaded: &Loaded,
    target: &str,
    environment: &[(OsString, OsString)],
) -> Vec<(OsString, OsString)> {
    let own = &loaded.config.runs[target].env;
    let written = loaded.project.target.get(target).map(|def| &def.value.env);
    let text = |name: &OsString, value: &OsString| {
        let name = name.to_str()?;
        let text = &written?.get(name)?.value;
        (text.contains(ROOT_WORD) && value.to_str() == own.get(name).map(String::as_str))
            .then(|| text.into())
    };
    environment
        .iter()
        .map(|(name, value)| {
            let value = text(name, value).unwrap_or_else(|| value.clone());
            (name.clone(), value)
        })
        .collect()
}

/// Whether no key says which value of `name` a build saw, so a build script watching it with
/// `rerun-if-env-changed` cannot safely reuse a cached pass: [`effective_environment`] leaves it
/// out, or holds what the target asked for and not what it was granted.
pub(super) fn env_is_unkeyed(name: &str, own: &BTreeMap<String, String>) -> bool {
    LEASE_ENV_NAMES.contains(&name) || !env_kept_in_key(name, own, crate::process::metered_tmpdir())
}

/// Whether a step's launch sets `name` itself, whatever it inherits: the run's folder and lease, the
/// grant, and the temporary folder, which is the run's own folder or the metered one. A step never
/// sees an inherited value of these, so neither its part of a key nor its context holds them, in
/// the starter and the worker alike.
pub(super) fn step_launch_sets(name: &str) -> bool {
    matches!(
        name,
        "TMPDIR" | TEMP_CONTROL_ENV | RUN_DIR_ENV | JUNIT_ENV | LEASE_ENV | CASE_LEASE_ENV
    ) || LEASE_ENV_NAMES.contains(&name)
}

fn env_kept_in_key(name: &str, own: &BTreeMap<String, String>, metered_tmpdir: bool) -> bool {
    match name {
        "TMPDIR" | TEMP_CONTROL_ENV => !metered_tmpdir,
        RUN_DIR_ENV | JUNIT_ENV | LEASE_ENV => false,
        CASE_LEASE_ENV | "OLDPWD" | "_" => own.contains_key(name),
        name => !LEASE_ENV_NAMES.contains(&name) || own.contains_key(name),
    }
}

fn effective_environment_with(
    environment: &BTreeMap<String, String>,
    own: &BTreeMap<String, String>,
    metered_tmpdir: bool,
) -> Vec<(OsString, OsString)> {
    environment
        .iter()
        .filter(|(name, _)| env_kept_in_key(name.as_str(), own, metered_tmpdir))
        .map(|(name, launched)| {
            let asked = own
                .get(name)
                .filter(|_| LEASE_ENV_NAMES.contains(&name.as_str()));
            (name.into(), asked.unwrap_or(launched).into())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{action, settings};
    use crate::verdict_cache::around;
    use fastgate_workspace::config::{Find, LoadOptions, TargetSetting, load, test_project};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;

    /// The boundary `suite` with the Rust tests `suite.t`, which have these options `more`.
    fn rust(more: &str) -> String {
        format!(
            "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
             test: {{ t: {{ packages: [a]{more} }} }}\n"
        )
    }

    /// The boundary `suite` with the command `suite.t`, which has these options `more`.
    fn command(more: &str) -> String {
        format!("paths: ['**']\ncustom: {{ t: {{ type: test, reads: []{more} }} }}\n")
    }

    /// The project with this boundary `suite` and with the files `beside`.
    fn load_fixture(suite: &str, beside: &[(&str, &str)]) -> fastgate_workspace::config::Loaded {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"a\"]\n",
        )
        .unwrap();
        let files = [&[("boundaries/suite.yaml", suite)], beside].concat();
        test_project::write(dir.path(), &files);
        load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap()
    }

    fn key_parts(suite: &str) -> (Vec<String>, Vec<u8>) {
        parts_of(&load_fixture(suite, &[]))
    }

    /// The parts of the key of `suite.t` under this file of the language Rust.
    fn under(file: &str) -> (Vec<String>, Vec<u8>) {
        parts_of(&load_fixture(&rust(""), &[("languages/rust.yaml", file)]))
    }

    fn parts_of(loaded: &fastgate_workspace::config::Loaded) -> (Vec<String>, Vec<u8>) {
        let root = loaded.root.to_string_lossy().into_owned();
        let (name, run) = loaded.config.runs.first_key_value().expect("a check");
        let steps = around::steps(&loaded.config, &[], run);
        let none = around::Inherits::new();
        let act = action(loaded, (name, run), (&steps, &none), super::Built::Alone)
            .unwrap()
            .iter()
            .map(|word| word.to_string_lossy().replace(&root, "<root>"))
            .collect();
        (act, settings(loaded, name, run))
    }

    #[test]
    fn an_unchanged_rust_check_has_the_same_action_and_settings() {
        assert_eq!(key_parts(&rust("")), key_parts(&rust("")));
    }

    /// The day of an entry passes with no edit to any file, so the key must tell it.
    #[test]
    fn a_skip_is_in_the_action_until_its_day() {
        let skip = "- { case: a tests::slow, reason: r, until: 9999-12-31 }\n";
        let mut loaded = load_fixture(&rust(""), &[("skip.yaml", skip)]);
        let (none, _) = key_parts(&rust(""));
        assert_ne!(parts_of(&loaded).0, none);
        loaded.config.runs.get_mut("suite.t").unwrap().skips[0].over = true;
        assert_eq!(parts_of(&loaded).0, none);
    }

    #[test]
    fn the_action_of_rust_tests_is_typed_json_and_no_debug_output() {
        let (action, _) = key_parts(&rust(""));
        assert_eq!(action[0], "test:rust");
        assert_eq!(action[1], "<root>");
        assert!(!action[2].contains("RustTest"), "{}", action[2]);
        assert!(!action[2].contains("RustBuild"), "{}", action[2]);
    }

    /// What the settings ask of the build and the run, under this file of the language Rust.
    fn asked(file: &str, limit: &str) -> Vec<u8> {
        let checks = format!("checks: {{ case-limit: {limit} }}\n");
        let beside = [("fastgate.yaml", &*checks), ("languages/rust.yaml", file)];
        let loaded = load_fixture(&rust(""), &beside);
        loaded.config.runs["suite.t"].settings.key_bytes()
    }

    #[test]
    fn a_setting_asks_for_the_same_however_it_is_spelled() {
        // The built-in debug is 0, and `project` takes it away.
        let built_in = asked("", "30s");
        assert_eq!(built_in, asked("profile: { debug: 0 }\n", "30s"));
        let project = "profile: { opt-level: project, debug: project, incremental: project }\n";
        assert_ne!(built_in, asked(project, "30s"));
        let of_debug = asked("profile: { debug: project }\n", "30s");
        assert_eq!(asked(project, "30s"), of_debug);

        let debug =
            |word| format!("profile: {{ opt-level: 0, debug: {word}, incremental: true }}\n");
        assert_eq!(
            asked(&debug("false"), "30s"),
            asked(&debug("none"), "30000ms")
        );
    }

    #[test]
    fn each_rust_setting_changes_its_own_key_part() {
        let (base_action, base_settings) = key_parts(&rust(""));
        let module = |name| key_parts(&rust(&format!(", programs: [lib], only: ['{name}::']")));
        assert_ne!(module("db").0, module("api").0);
        assert_ne!(module("db").0, key_parts(&rust(", programs: [lib]")).0);
        for option in [
            ", features: [extra]",
            ", build-type: release",
            ", ignored: all",
            ", target-dir: build",
            ", programs: [lib]",
            ", only: [part]",
        ] {
            let (act, _) = key_parts(&rust(option));
            assert_ne!(base_action, act, "action should change for {option}");
        }
        for profile in [
            "profile: { opt-level: 0 }\n",
            "profile: { debug: 2 }\n",
            "profile: { debug: project }\n",
            "profile: { incremental: false }\n",
        ] {
            let (act, set) = under(profile);
            assert_eq!(base_action, act, "action stays stable for {profile}");
            assert_ne!(base_settings, set, "settings should change for {profile}");
        }
    }

    /// Where a project says a setting of the Rust tests `suite.t`.
    #[derive(Debug)]
    enum Says {
        /// In the check itself.
        Option(&'static str),
        /// In this file, with this text.
        File(&'static str, &'static str),
        Nowhere,
    }

    /// Another value than the normal one for `setting`.
    fn mutated(setting: TargetSetting) -> Says {
        let rust = |text| Says::File("languages/rust.yaml", text);
        match setting {
            TargetSetting::Tier
            | TargetSetting::ShowInsights
            | TargetSetting::RustBuildOnce
            | TargetSetting::RustOneTarget => Says::Nowhere,
            TargetSetting::Parallel => Says::Option(", parallel: false"),
            TargetSetting::Budget => Says::Option(", case-limit: 45s"),
            TargetSetting::Timeout => Says::Option(", limit: 5m"),
            TargetSetting::FailFast => FAIL_FAST,
            TargetSetting::RustProfileOptLevel => rust("profile: { opt-level: 1 }\n"),
            TargetSetting::RustProfileDebug => rust("profile: { debug: 2 }\n"),
            TargetSetting::RustProfileIncremental => rust("profile: { incremental: false }\n"),
            TargetSetting::RustProfileCodegenUnits => rust("profile: { codegen-units: 16 }\n"),
            TargetSetting::RustProfileSplitDebuginfo => {
                rust("profile: { split-debuginfo: unpacked }\n")
            }
            TargetSetting::RustProfileDepsOptLevel => {
                rust("profile: { dependencies: { opt-level: 1 } }\n")
            }
            TargetSetting::RustProfileDepsDebug => {
                rust("profile: { dependencies: { debug: 2 } }\n")
            }
            TargetSetting::RustProfileDepsCodegenUnits => {
                rust("profile: { dependencies: { codegen-units: 8 } }\n")
            }
            TargetSetting::RustProfileDepsSplitDebuginfo => {
                rust("profile: { dependencies: { split-debuginfo: 'off' } }\n")
            }
            TargetSetting::RustProfilePackage => {
                rust("profile: { package: { a: { opt-level: 1 } } }\n")
            }
            TargetSetting::RustClippyAllTargets => rust("all-targets: false\n"),
            TargetSetting::RustClippyNoDeps => rust("no-deps: false\n"),
            TargetSetting::MypyIncremental => {
                Says::File("languages/python.yaml", "mypy-incremental: true\n")
            }
        }
    }

    const FAIL_FAST: Says = Says::File("fastgate.yaml", "checks: { fail-fast: false }\n");

    /// The key of the boundary that `suite` makes from the options of its check, with what is said.
    fn saying(suite: impl Fn(&str) -> String, says: &Says) -> (Vec<String>, Vec<u8>) {
        parts_of(&match *says {
            Says::Option(option) => load_fixture(&suite(option), &[]),
            Says::File(name, text) => load_fixture(&suite(""), &[(name, text)]),
            Says::Nowhere => load_fixture(&suite(""), &[]),
        })
    }

    /// Whether another value of `setting` starts Rust tests again. A limit can stop a test and never
    /// makes it pass. What the file of a language says of Clippy counts for Clippy's checks alone.
    const fn counts(setting: TargetSetting) -> bool {
        !matches!(
            setting,
            TargetSetting::Tier
                | TargetSetting::ShowInsights
                | TargetSetting::RustBuildOnce
                | TargetSetting::RustOneTarget
                | TargetSetting::Parallel
                | TargetSetting::Budget
                | TargetSetting::Timeout
                | TargetSetting::FailFast
                | TargetSetting::RustClippyAllTargets
                | TargetSetting::RustClippyNoDeps
                | TargetSetting::MypyIncremental
        )
    }

    #[test]
    fn every_setting_but_a_limit_and_those_of_other_tools_changes_the_key_of_rust_tests() {
        let base = key_parts(&rust(""));
        for &setting in TargetSetting::all() {
            let changed = saying(rust, &mutated(setting)) != base;
            assert_eq!(changed, counts(setting), "{setting:?}");
        }
    }

    #[test]
    fn no_limit_changes_the_key_of_a_command_with_a_report() {
        let junit = |more: &str| command(&format!(", run: ['true'], report: junit{more}"));
        let base = key_parts(&junit(""));
        for says in [
            Says::Option(", case-limit: 20s"),
            Says::Option(", limit: 5m"),
            Says::Option(", parallel: true"),
            FAIL_FAST,
        ] {
            assert_eq!(saying(junit, &says), base, "{says:?}");
        }
    }

    /// A group over two projects has no pass of its own, so nothing of it enters a key.
    #[test]
    fn a_group_that_runs_as_parts_has_no_key() {
        let parts = "language: go\nroot: [one, two]\npaths: ['**']\ntest: { t: {} }\n";
        let parts = load_fixture(parts, &[]);
        assert!(
            action(
                &parts,
                ("suite.t", &parts.config.runs["suite.t"]),
                (&[], &around::Inherits::new()),
                super::Built::Alone
            )
            .is_none()
        );
        let parts_def = &parts.project.target["suite.t"].value;
        for &setting in TargetSetting::all() {
            assert!(!setting.participation(parts_def).in_pass_key);
        }
    }

    #[test]
    fn the_grant_leaves_the_key_unless_the_target_sets_it() {
        let env = |threads: &str| {
            let names = ["CARGO_BUILD_JOBS", "FASTGATE_LEASE_THREADS", "OTHER"];
            names
                .map(|name| (name.to_owned(), threads.to_owned()))
                .into()
        };
        let none = BTreeMap::new();
        let key = |env, own: &BTreeMap<_, _>| super::effective_environment_with(&env, own, false);
        assert_eq!(key(env("2"), &none), [("OTHER".into(), "2".into())]);
        let own = |jobs: &str| BTreeMap::from([("CARGO_BUILD_JOBS".to_owned(), jobs.to_owned())]);
        let jobs = |granted, asked| key(env(granted), &own(asked)).swap_remove(0).1;
        assert_eq!(jobs("2", "8"), "8", "what the target asks for");
        assert_eq!(jobs("3", "8"), "8", "on every grant");
        assert_eq!(key(env("2"), &own("8")).len(), 2);
        assert!(super::env_is_unkeyed("CARGO_BUILD_JOBS", &none));
        assert!(super::env_is_unkeyed("CARGO_BUILD_JOBS", &own("8")));
        assert!(!super::env_is_unkeyed("OTHER", &own("8")));
    }

    #[test]
    fn each_runner_and_everything_around_a_check_has_its_own_action() {
        let go = |package: &str| {
            format!("language: go\npaths: ['**']\ntest: {{ t: {{ packages: ['{package}'] }} }}\n")
        };
        let checks = [
            command(", run: ['true']"),
            command(", run: ['true'], report: junit"),
            command(", run: ['true'], wrap: [env]"),
            command(", run: ['true', '{file}'], each: ['a/*']"),
            command(", run: ['true', '{file}'], each: ['b/*']"),
            go("./..."),
            go("./a"),
        ];
        let actions: BTreeSet<_> = checks.iter().map(|suite| key_parts(suite).0).collect();
        assert_eq!(actions.len(), checks.len(), "{actions:#?}");
    }

    /// A target behind a `[step]`, whose `body` stands at its end.
    fn stepped(body: &str) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        let text = format!(
            "[boundary.suite]\npaths = ['**']\n[target.t]\nboundary = 'suite'\n\
             runner = 'command'\ncommand = ['true']\nneeds = ['s']\n[step.s]\n{body}\n"
        );
        let file = dir.path().join("fastgate.toml");
        fastgate_workspace::config::migrate::write_test_project(file, text).unwrap();
        parts_of(&load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap()).0
    }

    #[test]
    fn each_step_before_a_target_has_its_own_action() {
        let steps = [
            "command = ['make']\ninputs = ['a']",
            "command = ['make']\ninputs = ['a']\noutputs = ['b']",
            "command = ['make']\ninputs = ['a']\nenv = { A = '1' }",
            "command = ['make']\ninputs = ['a']\nwrap = ['env']",
            "command = ['make', 'all']\ninputs = ['a']",
            "command = ['make']\ninputs = ['b']",
        ];
        let mut actions: BTreeSet<_> = steps.iter().map(|step| stepped(step)).collect();
        actions.insert(key_parts(&command(", run: ['true']")).0);
        assert_eq!(actions.len(), steps.len() + 1, "{actions:#?}");
    }

    #[test]
    fn every_name_dropped_by_key_or_launcher_is_refused_in_pass_env() {
        use fastgate_base::env::{
            ALL, LAUNCHER_STRIPPED_NAMES, LEASE_ENV_NAMES, TEMP_CONTROL_ENV, TOOL_WIDTH_ENV_NAMES,
        };
        use fastgate_workspace::config::session_environment::can_pass;

        let mut candidates = BTreeSet::new();
        candidates.extend(ALL);
        candidates.extend(LEASE_ENV_NAMES);
        candidates.extend(TOOL_WIDTH_ENV_NAMES);
        candidates.extend(LAUNCHER_STRIPPED_NAMES);
        candidates.extend([
            "_",
            TEMP_CONTROL_ENV,
            "TMPDIR",
            "DISPLAY",
            "LANG",
            "_CUSTOM",
        ]);
        let env: BTreeMap<String, String> = candidates
            .iter()
            .map(|&name| (name.to_owned(), "v".to_owned()))
            .collect();

        for metered_tmpdir in [false, true] {
            let kept: BTreeSet<String> =
                super::effective_environment_with(&env, &BTreeMap::new(), metered_tmpdir)
                    .into_iter()
                    .map(|(k, _)| k.into_string().unwrap())
                    .collect();
            for name in env.keys() {
                if !kept.contains(name) {
                    assert!(
                        !can_pass(name),
                        "`{name}` is dropped from the pass key (metered_tmpdir={metered_tmpdir}) but `can_pass` allowed it"
                    );
                }
            }
        }
        for name in LAUNCHER_STRIPPED_NAMES {
            assert!(
                !can_pass(name),
                "`{name}` is stripped by the launcher but `can_pass` allowed it"
            );
        }
        for allowed in ["DISPLAY", "LANG", "_CUSTOM"] {
            assert!(can_pass(allowed), "{allowed} should be allowed");
        }
    }
}
