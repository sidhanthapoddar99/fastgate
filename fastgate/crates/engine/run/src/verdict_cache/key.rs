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
        let mut bytes = run.settings.key_bytes();
        bytes.push(0);
        bytes.extend_from_slice(loaded.from_machine().as_bytes());
        return bytes;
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
    use fastgate_workspace::config::{Find, LoadOptions, TargetSetting, load};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;

    const BASE: &str = "[target.t]\nboundary = 'suite'\nrunner = \"rust\"\npackages = [\"a\"]\n";

    fn load_fixture(cfg: &str) -> fastgate_workspace::config::Loaded {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"a\"]\n",
        )
        .unwrap();
        let cfg = format!("[boundary.suite]\npaths = ['**']\n{cfg}");
        fastgate_workspace::config::migrate::write_test_project(
            dir.path().join("fastgate.toml"),
            cfg,
        )
        .unwrap();
        load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap()
    }

    fn key_parts(cfg: &str) -> (Vec<String>, Vec<u8>) {
        parts_of(&load_fixture(cfg))
    }

    fn parts_of(loaded: &fastgate_workspace::config::Loaded) -> (Vec<String>, Vec<u8>) {
        let root = loaded.root.to_string_lossy().into_owned();
        let run = &loaded.config.runs["t"];
        let steps = around::steps(&loaded.config, &[], run);
        let none = around::Inherits::new();
        let act = action(loaded, ("t", run), (&steps, &none), super::Built::Alone)
            .unwrap()
            .iter()
            .map(|word| word.to_string_lossy().replace(&root, "<root>"))
            .collect();
        (act, settings(loaded, "t", run))
    }

    #[test]
    fn an_unchanged_rust_target_has_the_same_action_and_settings() {
        assert_eq!(key_parts(BASE), key_parts(BASE));
    }

    /// The day of an entry passes with no edit to any file, so the key must tell it.
    #[test]
    fn a_skip_is_in_the_action_until_its_day() {
        let skip = "[[skip]]\ncase = \"a tests::slow\"\nreason = \"r\"\nuntil = 9999-12-31\n";
        let mut loaded = load_fixture(&format!("{skip}{BASE}"));
        let skipped = parts_of(&loaded);
        assert_ne!(skipped, key_parts(BASE));
        loaded.config.runs.get_mut("t").unwrap().skips[0].over = true;
        assert_eq!(parts_of(&loaded), key_parts(BASE));
    }

    #[test]
    fn old_style_and_new_style_configs_produce_identical_typed_key_parts() {
        let old_plain = "[project]\nid = \"old-pass\"\n[defaults]\ntier = \"fast\"\nbudget = \"30s\"\nfail_fast = true\n[rust]\nbuild-once = true\none-target = \"alone\"\n[target.t]\nboundary = 'suite'\nrunner = \"rust\"\npackages = [\"a\"]\n";
        let new_plain = "[general]\nid = \"old-pass\"\ntier = \"fast\"\n[test]\nbudget = \"30s\"\nfail-fast = true\n[rust.test]\nbuild-once = true\none-target = \"alone\"\n[target.t]\nboundary = 'suite'\nrunner = \"rust\"\npackages = [\"a\"]\n";
        let (a_old, s_old) = key_parts(old_plain);
        let (a_new, s_new) = key_parts(new_plain);
        assert_eq!(a_old, a_new);
        assert_eq!(s_old, s_new);
        // Typed JSON action, never Rust Debug output.
        assert_eq!(a_old[0], "test:rust");
        assert_eq!(a_old[1], "<root>");
        assert!(!a_old[2].contains("RustTest"), "{}", a_old[2]);
        assert!(!a_old[2].contains("RustBuild"), "{}", a_old[2]);

        // Built-in debug = 0 matches explicit debug = 0 / false / "none", and differs from
        // debug = "project" (which removes the built-in override).
        let explicit_zero = format!("{new_plain}[rust.test.profile]\ndebug = 0\n");
        assert_eq!(key_parts(new_plain), key_parts(&explicit_zero));
        let explicit_project = format!(
            "{new_plain}[rust.test.profile]\nopt-level = \"project\"\ndebug = \"project\"\nincremental = \"project\"\n"
        );
        assert_ne!(key_parts(new_plain), key_parts(&explicit_project));
        let project_debug_only = format!("{new_plain}[rust.test.profile]\ndebug = \"project\"\n");
        assert_eq!(key_parts(&explicit_project), key_parts(&project_debug_only));

        // Equivalent debug & duration spellings produce identical settings bytes.
        let spell_a = format!(
            "{new_plain}[rust.test.profile]\nopt-level = 0\ndebug = false\nincremental = true\n"
        );
        let spell_b = "[general]\nid = \"old-pass\"\ntier = \"fast\"\n[test]\nbudget = \"30000ms\"\nfail-fast = true\n[rust.test]\nbuild-once = true\none-target = \"alone\"\n[rust.test.profile]\nopt-level = 0\ndebug = \"none\"\nincremental = true\n[target.t]\nboundary = 'suite'\nrunner = \"rust\"\npackages = [\"a\"]\n";
        assert_eq!(key_parts(&spell_a), key_parts(spell_b));
    }

    #[test]
    fn each_rust_setting_changes_its_own_key_part() {
        let (base_action, base_settings) = key_parts(BASE);
        let module = |prefix| {
            key_parts(&format!(
                "{BASE}lib = true\ncase-prefixes = ['{prefix}::']\n"
            ))
        };
        assert_ne!(module("db").0, module("api").0);
        assert_ne!(module("db").0, key_parts(&format!("{BASE}lib = true\n")).0);
        for target_field in [
            "features = [\"extra\"]\n",
            "profile = \"release\"\n",
            "run-ignored = \"all\"\n",
            "target-dir = \"build\"\n",
            "lib = true\n",
            "filter = \"only\"\n",
        ] {
            let (act, _) = key_parts(&format!("{BASE}{target_field}"));
            assert_ne!(base_action, act, "action should change for {target_field}");
        }
        for setting_field in [
            "parallel = false\n",
            "budget = \"45s\"\n",
            "timeout = \"5m\"\n",
        ] {
            let (act, set) = key_parts(&format!("{BASE}{setting_field}"));
            assert_eq!(base_action, act, "action stays stable for {setting_field}");
            assert_ne!(
                base_settings, set,
                "settings should change for {setting_field}"
            );
        }
        for profile_field in [
            "[rust.test.profile]\nopt-level = 0\n",
            "[rust.test.profile]\ndebug = 2\n",
            "[rust.test.profile]\ndebug = \"project\"\n",
            "[rust.test.profile]\nincremental = false\n",
        ] {
            let (act, set) = key_parts(&format!("{profile_field}{BASE}"));
            assert_eq!(base_action, act, "action stays stable for {profile_field}");
            assert_ne!(
                base_settings, set,
                "settings should change for {profile_field}"
            );
        }
    }

    #[test]
    fn every_target_setting_mutation_matches_its_pass_key_flag() {
        // Explicit budget so changing tier does not trigger HEAVY_WITHOUT_BUDGET.
        let rust_base = "[target.t]\nboundary = 'suite'\nrunner = \"rust\"\npackages = [\"a\"]\nbudget = \"30s\"\n";
        let loaded_base = load_fixture(rust_base);
        let def = &loaded_base.project.target["t"].value;
        let base_key = key_parts(rust_base);

        for &setting in TargetSetting::all() {
            let mutated = match setting {
                TargetSetting::Parallel => format!("[rust.test]\nparallel = false\n{rust_base}"),
                TargetSetting::Budget => {
                    "[target.t]\nboundary = 'suite'\nrunner = \"rust\"\npackages = [\"a\"]\nbudget = \"45s\"\n"
                        .to_owned()
                }
                TargetSetting::Timeout => format!("{rust_base}timeout = \"5m\"\n"),
                TargetSetting::Tier => format!("{rust_base}tier = \"heavy\"\n"),
                TargetSetting::FailFast => format!("[test]\nfail-fast = false\n{rust_base}"),
                TargetSetting::ShowInsights => {
                    format!("[general]\nshow-insights = false\n{rust_base}")
                }
                TargetSetting::RustBuildOnce => {
                    format!("[rust.test]\nbuild-once = false\n{rust_base}")
                }
                TargetSetting::RustOneTarget => {
                    format!("[rust.test]\none-target = \"group\"\n{rust_base}")
                }
                TargetSetting::RustProfileOptLevel => {
                    format!("[rust.test.profile]\nopt-level = 1\n{rust_base}")
                }
                TargetSetting::RustProfileDebug => {
                    format!("[rust.test.profile]\ndebug = 2\n{rust_base}")
                }
                TargetSetting::RustProfileIncremental => {
                    format!("[rust.test.profile]\nincremental = false\n{rust_base}")
                }
                TargetSetting::RustProfileCodegenUnits => {
                    format!("[rust.test.profile]\ncodegen-units = 16\n{rust_base}")
                }
                TargetSetting::RustProfileSplitDebuginfo => {
                    format!("[rust.test.profile]\nsplit-debuginfo = \"unpacked\"\n{rust_base}")
                }
                TargetSetting::RustProfileDepsOptLevel => {
                    format!("[rust.test.profile.dependencies]\nopt-level = 1\n{rust_base}")
                }
                TargetSetting::RustProfileDepsDebug => {
                    format!("[rust.test.profile.dependencies]\ndebug = 2\n{rust_base}")
                }
                TargetSetting::RustProfileDepsCodegenUnits => {
                    format!("[rust.test.profile.dependencies]\ncodegen-units = 8\n{rust_base}")
                }
                TargetSetting::RustProfileDepsSplitDebuginfo => {
                    format!(
                        "[rust.test.profile.dependencies]\nsplit-debuginfo = \"off\"\n{rust_base}"
                    )
                }
                TargetSetting::RustProfilePackage => {
                    format!("[rust.test.profile.package.a]\nopt-level = 1\n{rust_base}")
                }
                TargetSetting::RustClippyAllTargets => {
                    format!("[rust.lint]\nall-targets = false\n{rust_base}")
                }
                TargetSetting::RustClippyNoDeps => {
                    format!("[rust.lint]\nno-deps = false\n{rust_base}")
                }
                TargetSetting::MypyIncremental => {
                    format!("[python.typecheck.mypy]\nincremental = true\n{rust_base}")
                }
            };
            let mutated_key = key_parts(&mutated);
            let changed = mutated_key != base_key;
            let expected = setting.participation(def).in_pass_key;
            assert_eq!(
                changed, expected,
                "setting {setting:?}: key changed={changed}, participation.in_pass_key={expected}"
            );
        }

        // Command with junit: action is Some and budget/timeout/threads change settings.
        let junit_base = "[target.t]\nboundary = 'suite'\nrunner = \"command\"\ncommand = [\"true\"]\njunit = true\nbudget = \"10s\"\n";
        let loaded_junit = load_fixture(junit_base);
        let junit_def = &loaded_junit.project.target["t"].value;
        let junit_key = key_parts(junit_base);
        for (setting, cfg) in [
            (
                TargetSetting::Budget,
                "[target.t]\nboundary = 'suite'\nrunner = \"command\"\ncommand = [\"true\"]\njunit = true\nbudget = \"20s\"\n",
            ),
            (
                TargetSetting::Timeout,
                "[target.t]\nboundary = 'suite'\nrunner = \"command\"\ncommand = [\"true\"]\njunit = true\nbudget = \"10s\"\ntimeout = \"5m\"\n",
            ),
            (
                TargetSetting::Parallel,
                "[target.t]\nboundary = 'suite'\nrunner = \"command\"\ncommand = [\"true\"]\njunit = true\nbudget = \"10s\"\nparallel = true\n",
            ),
            (
                TargetSetting::FailFast,
                "[test]\nfail-fast = false\n[target.t]\nboundary = 'suite'\nrunner = \"command\"\ncommand = [\"true\"]\njunit = true\nbudget = \"10s\"\n",
            ),
        ] {
            assert_eq!(
                key_parts(cfg) != junit_key,
                setting.participation(junit_def).in_pass_key,
                "junit command {setting:?}"
            );
        }

        // A `parts` target has no pass of its own, so nothing of it enters a key.
        let parts = load_fixture(
            "[target.t]\nboundary = 'suite'\nrunner = \"parts\"\nparts = [\"u\"]\n[target.u]\nboundary = 'suite'\nrunner = \"command\"\ncommand = [\"true\"]\nselection = \"opt-in\"\n",
        );
        assert!(
            action(
                &parts,
                ("t", &parts.config.runs["t"]),
                (&[], &around::Inherits::new()),
                super::Built::Alone
            )
            .is_none()
        );
        let parts_def = &parts.project.target["t"].value;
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
    fn each_runner_and_everything_around_a_target_has_its_own_action() {
        let command =
            "[target.t]\nboundary = 'suite'\nrunner = \"command\"\ncommand = [\"true\"]\n";
        let step = |body: &str| {
            format!(
                "{command}needs = [\"s\"]\n[step.s]\ncommand = [\"make\"]\ninputs = [\"a\"]\n{body}"
            )
        };
        let configs = [
            command.to_owned(),
            format!("{command}junit = true\n"),
            format!("{command}wrap = [\"env\"]\n"),
            format!("{command}path-independent = false\n"),
            step(""),
            step("outputs = [\"b\"]\n"),
            step("env = { A = \"1\" }\n"),
            step("wrap = [\"env\"]\n"),
            step("").replace("[\"make\"]", "[\"make\", \"all\"]"),
            step("").replace("inputs = [\"a\"]", "inputs = [\"b\"]"),
            "[target.t]\nboundary = 'suite'\nrunner = \"command\"\nper-file = { command = [\"true\", \"{file}\"], files = [\"a/*\"] }\n".into(),
            "[target.t]\nboundary = 'suite'\nrunner = \"command\"\nper-file = { command = [\"true\", \"{file}\"], files = [\"b/*\"] }\n".into(),
            "[target.t]\nboundary = 'suite'\nrunner = \"go\"\npackages = [\"./...\"]\n".into(),
            "[target.t]\nboundary = 'suite'\nrunner = \"go\"\npackages = [\"./a\"]\n".into(),
        ];
        let actions: BTreeSet<_> = configs.iter().map(|config| key_parts(config).0).collect();
        assert_eq!(actions.len(), configs.len(), "{actions:#?}");
        // A default that is written out changes nothing.
        let written = format!("{command}path-independent = true\n");
        assert_eq!(key_parts(command).0, key_parts(&written).0);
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
