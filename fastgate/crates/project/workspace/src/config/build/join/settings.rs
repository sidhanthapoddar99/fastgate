//! Typed setting readers built on [`Resolver`].

use super::{Resolver, Spec};
use crate::config::build::duration;
use crate::config::de::{Sink, read};
use crate::config::keys::project::{OneTarget, Runner, Tier};
use crate::config::keys::test_profile::{
    DebugInfo, OptLevel, ProfileScalar, ProfileValue, TestProfile,
};
use crate::config::tree::{Node, Value};
use fastgate_diag::Diagnostic;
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
        let debug = self
            .profile_field::<DebugInfo>("debug")
            .and_then(ProfileValue::into_option);
        let incremental = self
            .profile_field::<bool>("incremental")
            .and_then(ProfileValue::into_option);
        TestProfile {
            opt_level,
            debug,
            incremental,
        }
        .normalized()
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
