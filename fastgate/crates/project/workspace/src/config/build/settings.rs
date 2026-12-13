//! Effective per-target settings and their single source of truth for pass-key and build-group
//! participation.
//!
//! `EffectiveSettings` holds only values that affect how a target builds, runs or is judged,
//! normalized so equivalent spellings and `"project"` vs unset produce identical bytes.
//! Resolution trails (where each value came from) live beside it for reports and `config explain`,
//! never inside the hashed record.

use super::join::{Place, Resolver, Spec, wide_budget_paths, wide_threads_paths};
use super::runs::{DEFAULT_TIMEOUT, Run, RunKind};
use crate::config::keys::project::{Runner, Tier};
use crate::config::keys::target::TargetDef;
use crate::config::keys::test_profile::TestProfile;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::num::NonZeroU32;

/// Raised whenever a field changes meaning or the rule turning fields into tool arguments changes.
pub const SETTINGS_SCHEMA: u32 = 2;

/// Every target-level setting that enters either `EffectiveSettings`, build grouping, or
/// `config explain <target> <key>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetSetting {
    Threads,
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
            Self::Threads,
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
            Self::Budget | Self::Timeout | Self::Threads => KeyParticipation {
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

/// Whether a target with `def` can store and reuse a whole-target verdict pass.
pub fn stores_verdict_pass(def: &TargetDef) -> bool {
    matches!(def.runner, Runner::Rust)
        || (def.runner == Runner::Command
            && def.per_file.is_none()
            && def.junit.as_ref().is_some_and(|j| j.value))
}

/// Every effective setting in force for one target, split into build and run halves.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
pub struct BuildSettings {
    #[serde(default, skip_serializing_if = "TestProfile::is_empty_ref")]
    pub profile: Box<TestProfile>,
}

impl BuildSettings {
    pub fn is_empty(&self) -> bool {
        self.profile.is_empty()
    }
}

/// Run-time settings that change how cases execute or are judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct RunSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<NonZeroU32>,
    pub timeout_ms: u64,
}

impl Default for RunSettings {
    fn default() -> Self {
        Self {
            budget_ms: None,
            threads: None,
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, Place>,
}

/// Builds a target's [`EffectiveSettings`] and the winning [`Place`] of each applicable setting.
pub(super) fn resolve_target(
    resolver: &Resolver,
    name: &str,
    def: &TargetDef,
    run: &Run,
) -> (EffectiveSettings, BTreeMap<String, Place>) {
    let (build, threads) = match &run.kind {
        RunKind::Rust(rust) => (rust.build.settings.clone(), rust.threads),
        RunKind::Go(go) => (BuildSettings::default(), go.threads),
        RunKind::Command { threads, .. } => (BuildSettings::default(), *threads),
        RunKind::PerFile(pf) => (BuildSettings::default(), pf.threads),
        RunKind::Parts(_) => (BuildSettings::default(), None),
    };
    let settings = EffectiveSettings {
        schema: SETTINGS_SCHEMA,
        build,
        run: RunSettings {
            budget_ms: run.budget.map(duration_ms),
            threads,
            timeout_ms: duration_ms(run.timeout),
        },
    };
    let sources = collect_sources(resolver, name, def);
    (settings, sources)
}

fn collect_sources(resolver: &Resolver, name: &str, def: &TargetDef) -> BTreeMap<String, Place> {
    let mut sources = BTreeMap::new();
    let runner = def.runner;
    if runner == Runner::Parts {
        return sources;
    }
    let named_timeout = ["target", name, "timeout"];
    insert_winner(
        &mut sources,
        "timeout",
        resolver,
        &Spec {
            named_path: Some(&named_timeout),
            wide_paths: &[],
            built_in: Some(json!("60m")),
            in_pass_key: TargetSetting::Timeout.participation(def).in_pass_key,
            in_group_key: false,
        },
    );
    let per_case = matches!(runner, Runner::Rust | Runner::Go)
        || (runner == Runner::Command
            && (def.per_file.is_some() || def.junit.as_ref().is_some_and(|j| j.value)));
    let tier = def.tier.unwrap_or_else(|| resolver.tier());
    let named_budget = ["target", name, "budget"];
    insert_winner(
        &mut sources,
        "budget",
        resolver,
        &Spec {
            named_path: Some(&named_budget),
            wide_paths: if per_case {
                wide_budget_paths(runner)
            } else {
                &[]
            },
            built_in: (per_case && tier == Tier::Fast).then(|| json!("30s")),
            in_pass_key: TargetSetting::Budget.participation(def).in_pass_key,
            in_group_key: false,
        },
    );
    let named_threads = ["target", name, "threads"];
    insert_winner(
        &mut sources,
        "threads",
        resolver,
        &Spec {
            named_path: Some(&named_threads),
            wide_paths: wide_threads_paths(runner, def.rung),
            built_in: None,
            in_pass_key: TargetSetting::Threads.participation(def).in_pass_key,
            in_group_key: false,
        },
    );
    if runner == Runner::Rust && def.profile.is_none() {
        collect_rust_profile_sources(resolver, &mut sources);
    }
    sources
}

fn collect_rust_profile_sources(resolver: &Resolver, sources: &mut BTreeMap<String, Place>) {
    for field in [
        "opt-level",
        "debug",
        "incremental",
        "codegen-units",
        "split-debuginfo",
    ] {
        let path = ["rust", "test", "profile", field];
        insert_winner(
            sources,
            &format!("rust.test.profile.{field}"),
            resolver,
            &Spec {
                named_path: None,
                wide_paths: &[&path],
                built_in: (field == "debug").then(|| json!(0)),
                in_pass_key: true,
                in_group_key: true,
            },
        );
    }
    for field in ["opt-level", "codegen-units"] {
        let path = ["rust", "test", "profile", "dependencies", field];
        insert_winner(
            sources,
            &format!("rust.test.profile.dependencies.{field}"),
            resolver,
            &Spec {
                named_path: None,
                wide_paths: &[&path],
                built_in: None,
                in_pass_key: true,
                in_group_key: true,
            },
        );
    }
    for field in ["debug", "split-debuginfo"] {
        let dep_path = ["rust", "test", "profile", "dependencies", field];
        let base_path = ["rust", "test", "profile", field];
        insert_winner(
            sources,
            &format!("rust.test.profile.dependencies.{field}"),
            resolver,
            &Spec {
                named_path: None,
                wide_paths: &[&dep_path, &base_path],
                built_in: None,
                in_pass_key: true,
                in_group_key: true,
            },
        );
    }
    for crate_name in resolver.rust_profile_package_names() {
        for field in ["opt-level", "debug", "codegen-units", "split-debuginfo"] {
            let path = [
                "rust",
                "test",
                "profile",
                "package",
                crate_name.as_str(),
                field,
            ];
            insert_winner(
                sources,
                &format!("rust.test.profile.package.{crate_name}.{field}"),
                resolver,
                &Spec {
                    named_path: Some(&path),
                    wide_paths: &[],
                    built_in: None,
                    in_pass_key: true,
                    in_group_key: true,
                },
            );
        }
    }
}

fn insert_winner(
    sources: &mut BTreeMap<String, Place>,
    key: &str,
    resolver: &Resolver,
    spec: &Spec<'_>,
) {
    if let Some(winner) = resolver.resolve(spec).1.winner {
        sources.insert(key.to_owned(), winner);
    }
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
