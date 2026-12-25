//! Effective per-target settings and their single source of truth for pass-key and build-group
//! participation.
//!
//! `EffectiveSettings` holds only values that affect how a target builds, runs or is judged,
//! normalized so equivalent spellings and `"project"` vs unset produce identical bytes.
//! Resolution trails (where each value came from) live beside it for reports and `config explain`,
//! never inside the hashed record.

use super::join::{
    Place, Resolver, Spec, Trail, wide_budget_paths, wide_clippy_all_targets_paths,
    wide_clippy_no_deps_paths, wide_parallel_paths,
};
use super::runs::{DEFAULT_TIMEOUT, Run, RunKind};
use crate::config::keys::project::{Runner, Tier};
use crate::config::keys::target::TargetDef;
use crate::config::keys::test_profile::{PACKAGE_PROFILE_FIELDS, TestProfile};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Raised whenever a field changes meaning or the rule turning fields into tool arguments changes.
pub const SETTINGS_SCHEMA: u32 = 2;

/// Every target-level setting that enters either `EffectiveSettings`, build grouping, or
/// `config explain <target> <key>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetSetting {
    Parallel,
    Budget,
    Timeout,
    Tier,
    FailFast,
    ShowInsights,
    RustBuildOnce,
    RustOneTarget,
    RustProfileOptLevel,
    RustProfileDebug,
    RustProfileIncremental,
    RustProfileCodegenUnits,
    RustProfileSplitDebuginfo,
    RustProfileDepsOptLevel,
    RustProfileDepsDebug,
    RustProfileDepsCodegenUnits,
    RustProfileDepsSplitDebuginfo,
    RustProfilePackage,
    RustClippyAllTargets,
    RustClippyNoDeps,
    MypyIncremental,
}

/// Whether a setting enters a target's pass key or its Rust build group key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyParticipation {
    pub in_pass_key: bool,
    pub in_group_key: bool,
}

impl TargetSetting {
    /// Every target setting in a fixed order, for exhaustive tests.
    pub const fn all() -> &'static [Self] {
        &[
            Self::Parallel,
            Self::Budget,
            Self::Timeout,
            Self::Tier,
            Self::FailFast,
            Self::ShowInsights,
            Self::RustBuildOnce,
            Self::RustOneTarget,
            Self::RustProfileOptLevel,
            Self::RustProfileDebug,
            Self::RustProfileIncremental,
            Self::RustProfileCodegenUnits,
            Self::RustProfileSplitDebuginfo,
            Self::RustProfileDepsOptLevel,
            Self::RustProfileDepsDebug,
            Self::RustProfileDepsCodegenUnits,
            Self::RustProfileDepsSplitDebuginfo,
            Self::RustProfilePackage,
            Self::RustClippyAllTargets,
            Self::RustClippyNoDeps,
            Self::MypyIncremental,
        ]
    }

    /// Single source of truth for whether `self` enters the pass key or build group key of `def`.
    /// Read by both `config explain <target> <key>` and `EffectiveSettings`.
    pub fn participation(self, def: &TargetDef) -> KeyParticipation {
        let stores_pass = stores_verdict_pass(def);
        match self {
            Self::Budget | Self::Timeout | Self::Parallel => KeyParticipation {
                in_pass_key: stores_pass,
                in_group_key: false,
            },
            Self::RustProfileOptLevel
            | Self::RustProfileDebug
            | Self::RustProfileIncremental
            | Self::RustProfileCodegenUnits
            | Self::RustProfileSplitDebuginfo
            | Self::RustProfileDepsOptLevel
            | Self::RustProfileDepsDebug
            | Self::RustProfileDepsCodegenUnits
            | Self::RustProfileDepsSplitDebuginfo
            | Self::RustProfilePackage => {
                let active = def.runner == Runner::Rust && def.profile.is_none();
                KeyParticipation {
                    in_pass_key: active,
                    in_group_key: active,
                }
            }
            Self::RustBuildOnce | Self::RustOneTarget => KeyParticipation {
                in_pass_key: false,
                in_group_key: def.runner == Runner::Rust,
            },
            Self::RustClippyAllTargets | Self::RustClippyNoDeps => KeyParticipation {
                in_pass_key: def.runner == Runner::Clippy,
                in_group_key: false,
            },
            Self::Tier | Self::FailFast | Self::ShowInsights | Self::MypyIncremental => {
                KeyParticipation {
                    in_pass_key: false,
                    in_group_key: false,
                }
            }
        }
    }
}

/// Whether a target with `def` can store and reuse a verdict pass of its own. A check has none, and
/// each part of a `parts` target keeps its own.
pub fn stores_verdict_pass(def: &TargetDef) -> bool {
    matches!(def.runner, Runner::Command | Runner::Rust | Runner::Go) || def.runner.is_suite()
}

/// Every effective setting in force for one target, split into build and run halves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EffectiveSettings {
    pub build: BuildSettings,
    pub run: RunSettings,
    pub schema: u32,
}

impl Default for EffectiveSettings {
    fn default() -> Self {
        Self {
            build: BuildSettings::default(),
            run: RunSettings::default(),
            schema: SETTINGS_SCHEMA,
        }
    }
}

impl EffectiveSettings {
    /// Canonical UTF-8 JSON with sorted keys at every level and absent fields omitted.
    pub fn canonical_json(&self) -> String {
        let value = serde_json::to_value(self).expect("EffectiveSettings serializes to JSON");
        let sorted = sort_json(value);
        serde_json::to_string(&sorted).expect("sorted JSON serializes")
    }

    /// Bytes hashed into the verdict pass key's `settings` part: domain tag, schema number, then
    /// canonical JSON encoding.
    pub fn key_bytes(&self) -> Vec<u8> {
        let json = self.canonical_json();
        let mut out = Vec::with_capacity(24 + json.len());
        out.extend_from_slice(b"fastgate-settings\0");
        out.extend_from_slice(self.schema.to_string().as_bytes());
        out.push(0);
        out.extend_from_slice(json.as_bytes());
        out
    }
}

/// Build-time settings that change compiled bytes. Absent fields mean no override (`"project"`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct BuildSettings {
    #[serde(skip_serializing_if = "TestProfile::is_empty")]
    pub profile: Box<TestProfile>,
}

impl BuildSettings {
    pub fn is_empty(&self) -> bool {
        self.profile.is_empty()
    }
}

/// Run-time settings that change how cases execute or are judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RunSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel: Option<bool>,
    pub timeout_ms: u64,
}

impl Default for RunSettings {
    fn default() -> Self {
        Self {
            budget_ms: None,
            parallel: None,
            timeout_ms: duration_ms(DEFAULT_TIMEOUT),
        }
    }
}

/// The effective settings record together with each winning setting's place, for `run --json`.
/// Never hashed into any key.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TargetSettingsReport {
    #[serde(flatten)]
    pub settings: EffectiveSettings,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, Place>,
}

/// Whether a target can use several threads when its config has no word on it.
fn usual_parallel(def: &TargetDef) -> bool {
    def.runner != Runner::Command || def.per_file.is_some() || def.names_its_threads()
}

/// Builds a target's [`EffectiveSettings`].
pub(super) fn resolve_target(def: &TargetDef, run: &Run) -> EffectiveSettings {
    let build = match &run.kind {
        RunKind::Rust(rust) => rust.build.settings.clone(),
        _ => BuildSettings::default(),
    };
    let parallel = Some(run.kind.parallel()).filter(|parallel| *parallel != usual_parallel(def));
    EffectiveSettings {
        schema: SETTINGS_SCHEMA,
        build,
        run: RunSettings {
            budget_ms: run.budget.map(duration_ms),
            parallel,
            timeout_ms: duration_ms(run.timeout),
        },
    }
}

/// Builds winning setting places for every run target, computed on demand for run reports.
pub(crate) fn collect_all_sources(
    layers: &[crate::config::load::Layer],
    project: &crate::config::keys::project::ProjectFile,
    runs: &BTreeMap<String, Run>,
) -> BTreeMap<String, BTreeMap<String, Place>> {
    let resolver = Resolver::new(layers);
    let mut out = BTreeMap::new();
    for name in runs.keys() {
        if let Some(target) = project.target.get(name) {
            out.insert(
                name.clone(),
                collect_sources(&resolver, name, &target.value),
            );
        }
    }
    out
}

/// The winning place of each setting a run's report names. The parts runner has none.
fn collect_sources(
    resolver: &Resolver<'_>,
    name: &str,
    def: &TargetDef,
) -> BTreeMap<String, Place> {
    let mut sources = BTreeMap::new();
    if def.runner == Runner::Parts {
        return sources;
    }
    let mut add = |setting, key: &str| {
        let Some(place) = trail(resolver, name, def, setting, key).winner else {
            return;
        };
        // A report names no built-in level for dependencies, because the profile's own row has it,
        // and no built-in `parallel`, because the settings hold only one that differs.
        let built_in = place.source.as_deref() == Some("built-in");
        let unsaid = [TargetSetting::RustProfileDepsDebug, TargetSetting::Parallel];
        if !(built_in && unsaid.contains(&setting)) {
            sources.insert(key.to_owned(), place);
        }
    };
    add(TargetSetting::Timeout, "timeout");
    add(TargetSetting::Budget, "budget");
    add(TargetSetting::Parallel, "parallel");
    if def.runner == Runner::Rust && def.profile.is_none() {
        for (setting, key) in PROFILE_SETTINGS {
            add(setting, key);
        }
        for crate_name in resolver.rust_profile_package_names() {
            for field in PACKAGE_PROFILE_FIELDS {
                let key = format!("{PROFILE_PACKAGES}{crate_name}.{field}");
                add(TargetSetting::RustProfilePackage, &key);
            }
        }
    }
    sources
}

/// The `[rust.test.profile]` keys that hold for every crate or every dependency.
pub(in crate::config) const PROFILE_SETTINGS: [(TargetSetting, &str); 9] = {
    use TargetSetting as S;
    [
        (S::RustProfileOptLevel, "rust.test.profile.opt-level"),
        (S::RustProfileDebug, "rust.test.profile.debug"),
        (S::RustProfileIncremental, "rust.test.profile.incremental"),
        (
            S::RustProfileCodegenUnits,
            "rust.test.profile.codegen-units",
        ),
        (
            S::RustProfileSplitDebuginfo,
            "rust.test.profile.split-debuginfo",
        ),
        (
            S::RustProfileDepsOptLevel,
            "rust.test.profile.dependencies.opt-level",
        ),
        (
            S::RustProfileDepsDebug,
            "rust.test.profile.dependencies.debug",
        ),
        (
            S::RustProfileDepsCodegenUnits,
            "rust.test.profile.dependencies.codegen-units",
        ),
        (
            S::RustProfileDepsSplitDebuginfo,
            "rust.test.profile.dependencies.split-debuginfo",
        ),
    ]
};

/// The start of a key that sets one named crate's profile.
pub(in crate::config) const PROFILE_PACKAGES: &str = "rust.test.profile.package.";

/// Whether the target reports cases, each of which the wide budgets limit.
pub(in crate::config) fn reports_cases(def: &TargetDef) -> bool {
    match def.runner {
        Runner::Rust | Runner::Go => true,
        Runner::Command => def.per_file.is_some() || def.junit.as_ref().is_some_and(|j| j.value),
        runner => runner.is_suite(),
    }
}

/// How `setting`, spelled `key`, resolves for one target. `config explain` and a run's report both
/// ask here, so they never differ. Whether the target reads the setting is the caller's question.
pub(in crate::config) fn trail(
    resolver: &Resolver<'_>,
    target: &str,
    def: &TargetDef,
    setting: TargetSetting,
    key: &str,
) -> Trail {
    use TargetSetting as S;
    let (parent, field) = key.rsplit_once('.').unwrap_or(("", key));
    let crate_name = parent.strip_prefix(PROFILE_PACKAGES).unwrap_or("");
    let own = ["target", target, field];
    let package = ["rust", "test", "profile", "package", crate_name, field];
    let dependencies = ["rust", "test", "profile", "dependencies", field];
    let profile = ["rust", "test", "profile", field];
    let inherited: [&[&str]; 2] = [&dependencies, &profile];
    let debug_off = (field == "debug").then(|| json!(0));
    let (named, wide_paths, built_in): (_, &[&[&str]], _) = match setting {
        S::Parallel => {
            let wide = wide_parallel_paths(def.runner, def.rung);
            (Some(&own[..]), wide, Some(json!(usual_parallel(def))))
        }
        S::Budget if reports_cases(def) => {
            let fast = def.tier.unwrap_or_else(|| resolver.tier()) == Tier::Fast;
            let built_in = fast.then(|| json!("30s"));
            (Some(&own[..]), wide_budget_paths(def.runner), built_in)
        }
        S::Budget => (Some(&own[..]), &[], None),
        S::Timeout => (Some(&own[..]), &[], Some(json!("60m"))),
        S::Tier => (Some(&own[..]), &[&["general", "tier"]], Some(json!("fast"))),
        S::FailFast => (None, &[&["test", "fail-fast"]], Some(json!(true))),
        S::ShowInsights => (None, &[&["general", "show-insights"]], Some(json!(true))),
        S::RustBuildOnce => (None, &[&["rust", "test", "build-once"]], Some(json!(true))),
        S::RustOneTarget => (
            None,
            &[&["rust", "test", "one-target"]],
            Some(json!("auto")),
        ),
        S::RustProfileOptLevel
        | S::RustProfileDebug
        | S::RustProfileIncremental
        | S::RustProfileCodegenUnits
        | S::RustProfileSplitDebuginfo => (None, &inherited[1..], debug_off),
        S::RustProfileDepsOptLevel | S::RustProfileDepsCodegenUnits => {
            (None, &inherited[..1], None)
        }
        S::RustProfileDepsDebug | S::RustProfileDepsSplitDebuginfo => (None, &inherited, debug_off),
        S::RustProfilePackage => (Some(&package[..]), &[], None),
        S::RustClippyAllTargets => (
            Some(&own[..]),
            wide_clippy_all_targets_paths(def.rung),
            Some(json!(true)),
        ),
        S::RustClippyNoDeps => (
            Some(&own[..]),
            wide_clippy_no_deps_paths(def.rung),
            Some(json!(true)),
        ),
        S::MypyIncremental => (
            None,
            &[&["python", "typecheck", "mypy", "incremental"]],
            Some(json!(false)),
        ),
    };
    let part = setting.participation(def);
    let spec = Spec {
        named_path: named,
        wide_paths,
        built_in,
        in_pass_key: part.in_pass_key,
        in_group_key: part.in_group_key,
    };
    resolver.resolve(&spec).1
}

fn duration_ms(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn sort_json(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let ordered: BTreeMap<String, Value> =
                map.into_iter().map(|(k, v)| (k, sort_json(v))).collect();
            Value::Object(ordered.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sort_json).collect()),
        other => other,
    }
}
