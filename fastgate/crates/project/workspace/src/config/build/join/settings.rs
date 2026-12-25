//! Typed setting readers built on [`Resolver`].

use super::{Resolver, Spec, wide_parallel_paths};
use crate::config::build::duration;
use crate::config::de::{Sink, read};
use crate::config::keys::project::{OneTarget, Rung, Runner, Tier};
use crate::config::keys::share_builds::ShareBuilds;
use crate::config::keys::test_profile::{
    DebugInfo, PackageProfile, ProfileScalar, ProfileValue, TestProfile,
};
use crate::config::load::LayerKind;
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value};
use fastgate_diag::Diagnostic;
use serde::de::DeserializeOwned;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

impl Resolver<'_> {
    /// The value that wins one setting, by the rule `config explain` shows.
    fn winner(&self, named_path: Option<&[&str]>, wide_paths: &[&[&str]]) -> Option<&Node> {
        self.resolve(&Spec {
            named_path,
            wide_paths,
            ..Spec::default()
        })
        .0
    }

    /// The winner read as a `T`. The layer checks already reported one that does not read.
    fn setting<T: DeserializeOwned>(&self, named: Option<&[&str]>, wide: &[&[&str]]) -> Option<T> {
        read(self.winner(named, wide)?, "", &Sink::default())
    }

    /// A switch that is on unless a layer turns it off.
    fn flag(&self, wide: &[&[&str]]) -> bool {
        self.setting(None, wide).unwrap_or(true)
    }

    pub fn tier(&self) -> Tier {
        self.setting(None, &[&["general", "tier"]])
            .unwrap_or_default()
    }

    pub fn target_tier(&self, target: &str) -> Tier {
        self.setting(Some(&["target", target, "tier"]), &[&["general", "tier"]])
            .unwrap_or_default()
    }

    pub fn show_insights(&self) -> bool {
        self.flag(&[&["general", "show-insights"]])
    }

    pub fn fail_fast(&self) -> bool {
        self.flag(&[&["test", "fail-fast"]])
    }

    pub fn default_budget(&self, faults: &mut Vec<Diagnostic>) -> Duration {
        self.budget(&[&["test", "budget"]], faults)
    }

    pub fn target_fast_budget(&self, runner: Runner, faults: &mut Vec<Diagnostic>) -> Duration {
        self.budget(wide_budget_paths(runner), faults)
    }

    /// Whether a test runner's or a check tool's target may use more than one thread at once: it
    /// may, unless a layer says no.
    pub fn target_parallel(&self, target: &str, runner: Runner, rung: Rung) -> bool {
        let wide = wide_parallel_paths(runner, rung);
        self.setting(Some(&["target", target, "parallel"]), wide)
            .unwrap_or(true)
    }

    pub fn rust_build_once(&self) -> bool {
        self.flag(&[&["rust", "test", "build-once"]])
    }

    pub fn rust_one_target(&self) -> OneTarget {
        self.setting(None, &[&["rust", "test", "one-target"]])
            .unwrap_or_default()
    }

    pub fn rust_share_builds(&self) -> ShareBuilds {
        self.setting(None, &[&["rust", "test", "share-builds"]])
            .unwrap_or_default()
    }

    pub fn rust_test_profile(&self) -> TestProfile {
        let own = |field| ["rust", "test", "profile", field];
        let deps = |field| ["rust", "test", "profile", "dependencies", field];
        let package = |name: &String| {
            let of = |field| ["rust", "test", "profile", "package", name, field];
            PackageProfile {
                opt_level: self.setting(Some(&of("opt-level")), &[]),
                debug: self.setting(Some(&of("debug")), &[]),
                codegen_units: self.setting(Some(&of("codegen-units")), &[]),
                split_debuginfo: self.setting(Some(&of("split-debuginfo")), &[]),
            }
        };
        TestProfile {
            opt_level: self.profile("opt-level"),
            debug: match self.setting(None, &[&own("debug")]) {
                Some(value) => ProfileValue::into_option(value),
                None => Some(DebugInfo::Level(0)),
            },
            incremental: self.profile("incremental"),
            codegen_units: self.profile("codegen-units"),
            split_debuginfo: self.profile("split-debuginfo"),
            dependencies: PackageProfile {
                opt_level: self.setting(None, &[&deps("opt-level")]),
                debug: self.setting(None, &[&deps("debug"), &own("debug")]),
                codegen_units: self.setting(None, &[&deps("codegen-units")]),
                split_debuginfo: self
                    .setting(None, &[&deps("split-debuginfo"), &own("split-debuginfo")]),
            },
            package: self
                .rust_profile_package_names()
                .into_iter()
                .map(|name| (name.clone(), package(&name)))
                .filter(|(_, profile)| !profile.is_empty())
                .collect(),
        }
        .normalized()
    }

    /// One `rust.test.profile` override, or `None` to leave Cargo's own value.
    fn profile<T: ProfileScalar>(&self, field: &str) -> Option<T> {
        self.setting(None, &[&["rust", "test", "profile", field]])
            .and_then(ProfileValue::into_option)
    }

    /// True when any configuration layer explicitly set `rust.test.profile.debug` rather than
    /// falling back to the built-in `0` default.
    pub fn rust_test_profile_debug_is_explicit(&self) -> bool {
        self.setting::<ProfileValue<DebugInfo>>(None, &[&["rust", "test", "profile", "debug"]])
            .is_some()
    }

    /// Every entry under `[rust.test.profile.package]`, lowest layer first.
    fn profile_packages(&self) -> impl Iterator<Item = (&LayerKind, &String, &Entry)> {
        self.layers.iter().flat_map(|(kind, trees)| {
            trees.iter().flat_map(move |tree| {
                tree.at(&["rust", "test", "profile", "package"])
                    .and_then(Node::table)
                    .into_iter()
                    .flat_map(move |table| table.entries.iter().map(move |(n, e)| (kind, n, e)))
            })
        })
    }

    /// Every crate name written under `[rust.test.profile.package.<name>]` in any layer.
    pub fn rust_profile_package_names(&self) -> BTreeSet<String> {
        self.profile_packages()
            .map(|(_, name, _)| name.clone())
            .collect()
    }

    /// Crates named under `[rust.test.profile.package.<name>]` in project, include, extra, local
    /// or `--set` layers (excluding global-only entries, which are ignored when a project lacks
    /// that crate).
    pub fn rust_test_profile_strict_packages(&self) -> BTreeMap<String, Source> {
        self.profile_packages()
            .filter(|(kind, ..)| !matches!(kind, LayerKind::Global | LayerKind::Reserve))
            .map(|(_, name, entry)| (name.clone(), entry.key_source.clone()))
            .collect()
    }

    pub fn rust_clippy_all_targets(&self, rung: Rung) -> bool {
        self.flag(wide_clippy_all_targets_paths(rung))
    }

    pub fn rust_clippy_no_deps(&self, rung: Rung) -> bool {
        self.flag(wide_clippy_no_deps_paths(rung))
    }

    /// `typescript.typecheck.checker`: whether the project keeps its `tsc` targets on tsc.
    pub fn typescript_keeps_tsc(&self) -> bool {
        self.setting::<String>(None, &[&["typescript", "typecheck", "checker"]])
            .is_some_and(|checker| checker == "tsc")
    }

    pub fn mypy_incremental(&self) -> bool {
        self.setting(None, &[&["python", "typecheck", "mypy", "incremental"]])
            .unwrap_or(false)
    }

    /// The budget the winner of `wide` sets, or the built-in 30 seconds.
    fn budget(&self, wide: &[&[&str]], faults: &mut Vec<Diagnostic>) -> Duration {
        let Some(node) = self.winner(None, wide) else {
            return Duration::from_secs(30);
        };
        let Value::String(text) = &node.value else {
            return Duration::ZERO;
        };
        fastgate_base::duration::parse(text).unwrap_or_else(|_| {
            faults.extend(duration::fault(text, &node.source, "test.budget"));
            Duration::ZERO
        })
    }
}

pub fn wide_budget_paths(runner: Runner) -> &'static [&'static [&'static str]] {
    match runner {
        Runner::Rust => &[&["rust", "test", "budget"], &["test", "budget"]],
        Runner::Go => &[&["go", "test", "budget"], &["test", "budget"]],
        Runner::Pytest => &[&["python", "test", "budget"], &["test", "budget"]],
        Runner::Vitest | Runner::Jest | Runner::Bun => {
            &[&["typescript", "test", "budget"], &["test", "budget"]]
        }
        Runner::Command | Runner::Cmake | Runner::Dotnet => &[&["test", "budget"]],
        _ => &[],
    }
}

pub fn wide_clippy_all_targets_paths(rung: Rung) -> &'static [&'static [&'static str]] {
    match rung {
        Rung::Typecheck => &[
            &["rust", "typecheck", "all-targets"],
            &["rust", "all-targets"],
        ],
        _ => &[&["rust", "lint", "all-targets"], &["rust", "all-targets"]],
    }
}

pub fn wide_clippy_no_deps_paths(rung: Rung) -> &'static [&'static [&'static str]] {
    match rung {
        Rung::Typecheck => &[&["rust", "typecheck", "no-deps"], &["rust", "no-deps"]],
        _ => &[&["rust", "lint", "no-deps"], &["rust", "no-deps"]],
    }
}
