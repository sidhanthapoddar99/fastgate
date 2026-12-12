//! Typed setting readers built on [`Resolver`].

use super::{Resolver, Spec};
use crate::config::build::duration;
use crate::config::de::{Sink, read};
use crate::config::keys::project::{OneTarget, Rung, Runner, Tier};
use crate::config::keys::test_profile::{
    DebugInfo, OptLevel, PackageProfile, ProfileScalar, ProfileValue, SplitDebuginfo, TestProfile,
};
use crate::config::load::LayerKind;
use crate::config::tree::source::Source;
use crate::config::tree::{Node, Value};
use fastgate_diag::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::time::Duration;

impl Resolver {
    pub fn tier(&self) -> Tier {
        let spec = Spec {
            named_path: None,
            wide_paths: &[&["general", "tier"]],
            built_in: Some(serde_json::json!("fast")),
            in_pass_key: false,
            in_group_key: false,
        };
        self.resolve(&spec)
            .0
            .and_then(|n| read::<Tier>(n, "general.tier", &Sink::default()))
            .unwrap_or(Tier::Fast)
    }

    pub fn target_tier(&self, target: &str) -> Tier {
        let named = ["target", target, "tier"];
        let spec = Spec {
            named_path: Some(&named),
            wide_paths: &[&["general", "tier"]],
            built_in: Some(serde_json::json!("fast")),
            in_pass_key: false,
            in_group_key: false,
        };
        self.resolve(&spec)
            .0
            .and_then(|n| read::<Tier>(n, "tier", &Sink::default()))
            .unwrap_or(Tier::Fast)
    }

    pub fn show_insights(&self) -> bool {
        let spec = Spec {
            named_path: None,
            wide_paths: &[&["general", "show-insights"]],
            built_in: Some(serde_json::json!(true)),
            in_pass_key: false,
            in_group_key: false,
        };
        self.resolve(&spec)
            .0
            .and_then(|n| match n.value {
                Value::Bool(v) => Some(v),
                _ => None,
            })
            .unwrap_or(true)
    }

    pub fn fail_fast(&self) -> bool {
        let spec = Spec {
            named_path: None,
            wide_paths: &[&["test", "fail-fast"]],
            built_in: Some(serde_json::json!(true)),
            in_pass_key: false,
            in_group_key: false,
        };
        self.resolve(&spec)
            .0
            .and_then(|n| match n.value {
                Value::Bool(v) => Some(v),
                _ => None,
            })
            .unwrap_or(true)
    }

    pub fn default_budget(&self, faults: &mut Vec<Diagnostic>) -> Duration {
        let spec = Spec {
            named_path: None,
            wide_paths: &[&["test", "budget"]],
            built_in: Some(serde_json::json!("30s")),
            in_pass_key: true,
            in_group_key: false,
        };
        self.parse_budget(self.resolve(&spec).0, "test.budget", faults)
    }

    pub fn target_fast_budget(&self, runner: Runner, faults: &mut Vec<Diagnostic>) -> Duration {
        let wide = wide_budget_paths(runner);
        let spec = Spec {
            named_path: None,
            wide_paths: wide,
            built_in: Some(serde_json::json!("30s")),
            in_pass_key: true,
            in_group_key: false,
        };
        self.parse_budget(self.resolve(&spec).0, "test.budget", faults)
    }

    pub fn target_threads(&self, target: &str, runner: Runner) -> Option<NonZeroU32> {
        let wide = wide_threads_paths(runner);
        let named = ["target", target, "threads"];
        let spec = Spec {
            named_path: Some(&named),
            wide_paths: wide,
            built_in: None,
            in_pass_key: matches!(runner, Runner::Rust | Runner::Go),
            in_group_key: false,
        };
        self.resolve(&spec)
            .0
            .and_then(|n| read::<NonZeroU32>(n, "threads", &Sink::default()))
    }

    pub fn rust_build_once(&self) -> bool {
        let spec = Spec {
            named_path: None,
            wide_paths: &[&["rust", "test", "build-once"]],
            built_in: Some(serde_json::json!(true)),
            in_pass_key: false,
            in_group_key: true,
        };
        self.resolve(&spec)
            .0
            .and_then(|n| match n.value {
                Value::Bool(v) => Some(v),
                _ => None,
            })
            .unwrap_or(true)
    }

    pub fn rust_one_target(&self) -> OneTarget {
        let spec = Spec {
            named_path: None,
            wide_paths: &[&["rust", "test", "one-target"]],
            built_in: Some(serde_json::json!("alone")),
            in_pass_key: false,
            in_group_key: true,
        };
        self.resolve(&spec)
            .0
            .and_then(|n| read::<OneTarget>(n, "rust.test.one-target", &Sink::default()))
            .unwrap_or(OneTarget::Alone)
    }

    pub fn rust_test_profile(&self) -> TestProfile {
        let opt_level = self
            .profile_field::<OptLevel>("opt-level")
            .and_then(ProfileValue::into_option);
        let debug = match self.profile_field::<DebugInfo>("debug") {
            Some(value) => value.into_option(),
            None => Some(DebugInfo::Level(0)),
        };
        let incremental = self
            .profile_field::<bool>("incremental")
            .and_then(ProfileValue::into_option);
        let codegen_units = self
            .profile_field::<NonZeroU32>("codegen-units")
            .and_then(ProfileValue::into_option);
        let split_debuginfo = self
            .profile_field::<SplitDebuginfo>("split-debuginfo")
            .and_then(ProfileValue::into_option);
        let dependencies = PackageProfile {
            opt_level: self.deps_only_field::<OptLevel>("opt-level"),
            debug: self.deps_wide_field::<DebugInfo>("debug"),
            codegen_units: self.deps_only_field::<NonZeroU32>("codegen-units"),
            split_debuginfo: self.deps_wide_field::<SplitDebuginfo>("split-debuginfo"),
        };
        let mut package = BTreeMap::new();
        for crate_name in self.rust_profile_package_names() {
            let pkg = PackageProfile {
                opt_level: self.package_field::<OptLevel>(&crate_name, "opt-level"),
                debug: self.package_field::<DebugInfo>(&crate_name, "debug"),
                codegen_units: self.package_field::<NonZeroU32>(&crate_name, "codegen-units"),
                split_debuginfo: self
                    .package_field::<SplitDebuginfo>(&crate_name, "split-debuginfo"),
            };
            if !pkg.is_empty() {
                package.insert(crate_name, pkg);
            }
        }
        TestProfile {
            opt_level,
            debug,
            incremental,
            codegen_units,
            split_debuginfo,
            dependencies,
            package,
        }
        .normalized()
    }

    /// True when any configuration layer explicitly set `rust.test.profile.debug` rather than
    /// falling back to the built-in `0` default.
    pub fn rust_test_profile_debug_is_explicit(&self) -> bool {
        self.profile_field::<DebugInfo>("debug").is_some()
    }

    /// Every crate name written under `[rust.test.profile.package.<name>]` in any layer.
    pub fn rust_profile_package_names(&self) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for (_, tree) in &self.layers {
            if let Some(table) = tree
                .at(&["rust", "test", "profile", "package"])
                .and_then(Node::table)
            {
                names.extend(table.entries.keys().cloned());
            }
        }
        names
    }

    /// Crates named under `[rust.test.profile.package.<name>]` in project, include, extra, local
    /// or `--set` layers (excluding global-only entries, which are ignored when a project lacks
    /// that crate).
    pub fn rust_test_profile_strict_packages(&self) -> BTreeMap<String, Source> {
        let mut strict = BTreeMap::new();
        for (kind, tree) in &self.layers {
            if matches!(kind, LayerKind::Global | LayerKind::Reserve) {
                continue;
            }
            if let Some(table) = tree
                .at(&["rust", "test", "profile", "package"])
                .and_then(Node::table)
            {
                for (name, entry) in &table.entries {
                    strict.insert(name.clone(), entry.key_source.clone());
                }
            }
        }
        strict
    }

    pub fn rust_clippy_all_targets(&self, rung: Rung) -> bool {
        let spec = Spec {
            named_path: None,
            wide_paths: wide_clippy_all_targets_paths(rung),
            built_in: Some(serde_json::json!(true)),
            in_pass_key: true,
            in_group_key: false,
        };
        self.resolve(&spec)
            .0
            .and_then(|n| match n.value {
                Value::Bool(v) => Some(v),
                _ => None,
            })
            .unwrap_or(true)
    }

    pub fn rust_clippy_no_deps(&self, rung: Rung) -> bool {
        let spec = Spec {
            named_path: None,
            wide_paths: wide_clippy_no_deps_paths(rung),
            built_in: Some(serde_json::json!(true)),
            in_pass_key: true,
            in_group_key: false,
        };
        self.resolve(&spec)
            .0
            .and_then(|n| match n.value {
                Value::Bool(v) => Some(v),
                _ => None,
            })
            .unwrap_or(true)
    }

    pub fn rust_clippy_threads(&self, rung: Rung) -> Option<NonZeroU32> {
        let spec = Spec {
            named_path: None,
            wide_paths: wide_clippy_threads_paths(rung),
            built_in: None,
            in_pass_key: false,
            in_group_key: false,
        };
        self.resolve(&spec)
            .0
            .and_then(|n| read::<NonZeroU32>(n, "threads", &Sink::default()))
    }

    fn profile_field<T: ProfileScalar>(&self, field: &str) -> Option<ProfileValue<T>> {
        let path = ["rust", "test", "profile", field];
        let spec = Spec {
            named_path: None,
            wide_paths: &[&path],
            built_in: None,
            in_pass_key: true,
            in_group_key: true,
        };
        let node = self.resolve(&spec).0?;
        read::<ProfileValue<T>>(
            node,
            &format!("rust.test.profile.{field}"),
            &Sink::default(),
        )
    }

    fn deps_only_field<T: ProfileScalar>(&self, field: &str) -> Option<ProfileValue<T>> {
        let path = ["rust", "test", "profile", "dependencies", field];
        let spec = Spec {
            named_path: None,
            wide_paths: &[&path],
            built_in: None,
            in_pass_key: true,
            in_group_key: true,
        };
        let node = self.resolve(&spec).0?;
        read::<ProfileValue<T>>(
            node,
            &format!("rust.test.profile.dependencies.{field}"),
            &Sink::default(),
        )
    }

    fn deps_wide_field<T: ProfileScalar>(&self, field: &str) -> Option<ProfileValue<T>> {
        let dep_path = ["rust", "test", "profile", "dependencies", field];
        let base_path = ["rust", "test", "profile", field];
        let spec = Spec {
            named_path: None,
            wide_paths: &[&dep_path, &base_path],
            built_in: None,
            in_pass_key: true,
            in_group_key: true,
        };
        let node = self.resolve(&spec).0?;
        read::<ProfileValue<T>>(
            node,
            &format!("rust.test.profile.dependencies.{field}"),
            &Sink::default(),
        )
    }

    fn package_field<T: ProfileScalar>(
        &self,
        crate_name: &str,
        field: &str,
    ) -> Option<ProfileValue<T>> {
        let path = ["rust", "test", "profile", "package", crate_name, field];
        let spec = Spec {
            named_path: Some(&path),
            wide_paths: &[],
            built_in: None,
            in_pass_key: true,
            in_group_key: true,
        };
        let node = self.resolve(&spec).0?;
        read::<ProfileValue<T>>(
            node,
            &format!("rust.test.profile.package.{crate_name}.{field}"),
            &Sink::default(),
        )
    }

    fn parse_budget(
        &self,
        node: Option<&Node>,
        key: &str,
        faults: &mut Vec<Diagnostic>,
    ) -> Duration {
        let Some(node) = node else {
            return Duration::from_secs(30);
        };
        let Value::String(text) = &node.value else {
            return Duration::ZERO;
        };
        fastgate_base::duration::parse(text).unwrap_or_else(|_| {
            faults.extend(duration::fault(text, &node.source, key));
            Duration::ZERO
        })
    }
}

pub fn wide_threads_paths(runner: Runner) -> &'static [&'static [&'static str]] {
    match runner {
        Runner::Rust => &[
            &["rust", "test", "threads"],
            &["rust", "threads"],
            &["test", "threads"],
        ],
        Runner::Go => &[
            &["go", "test", "threads"],
            &["go", "threads"],
            &["test", "threads"],
        ],
        _ => &[],
    }
}

pub fn wide_budget_paths(runner: Runner) -> &'static [&'static [&'static str]] {
    match runner {
        Runner::Rust => &[&["rust", "test", "budget"], &["test", "budget"]],
        Runner::Go => &[&["go", "test", "budget"], &["test", "budget"]],
        Runner::Command => &[&["test", "budget"]],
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

pub fn wide_clippy_threads_paths(rung: Rung) -> &'static [&'static [&'static str]] {
    match rung {
        Rung::Typecheck => &[&["rust", "typecheck", "threads"], &["rust", "threads"]],
        _ => &[&["rust", "lint", "threads"], &["rust", "threads"]],
    }
}
