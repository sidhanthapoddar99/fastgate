//! `fastgate config explain <target> <key>`: explains which layer and table won a setting for a
//! specific target, and every value that lost with its reason.

use crate::config::build::join::{
    Loser, Place, Resolver, Trail, is_wide_parallel_key, names, wide_budget_paths,
    wide_parallel_paths,
};
use crate::config::build::settings::{
    PROFILE_PACKAGES, PROFILE_SETTINGS, TargetSetting, reports_cases, trail,
};
use crate::config::keys::target::{Rung, Runner, TargetDef};
use crate::config::keys::test_profile::PACKAGE_PROFILE_FIELDS;
use crate::config::load::Loaded;
use crate::config::load::migrate::{self, numbers};
use fastgate_diag::{Diagnostic, codes};
use serde::Serialize;
use serde_json::Value;

/// Target-scoped explanation of one config key.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TargetExplanation {
    pub key: String,
    pub target: String,
    pub applies: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_applicable_reason: Option<String>,
    pub value: Option<Value>,
    pub winner: Option<Place>,
    pub losers: Vec<Loser>,
    pub reason: Option<String>,
    pub built_in: Option<Value>,
    pub in_pass_key: bool,
    pub in_group_key: bool,
}

/// Resolves `raw_key` for `target` in `loaded`, returning the winning value, winner place, losers
/// and key-participation flags.
pub fn explain_target(
    loaded: &Loaded,
    target: &str,
    raw_key: &str,
) -> fastgate_diag::Result<TargetExplanation> {
    let Some(target_def) = loaded.project.target.get(target) else {
        let mut diag = Diagnostic::error(
            &codes::run::UNKNOWN_TARGET,
            format!("no target is called `{target}`"),
        );
        let known: Vec<&str> = loaded.project.target.keys().map(String::as_str).collect();
        if !known.is_empty() {
            diag = diag.note(format!("known targets: {}", known.join(", ")));
        }
        return Err(diag.into());
    };
    let shown = match raw_key {
        numbers::OLD => numbers::NEW.to_owned(),
        _ => migrate::canonical_key(raw_key).unwrap_or_else(|| raw_key.to_owned()),
    };
    let key = match shown.strip_prefix(&format!("target.{target}.")) {
        Some(own @ ("parallel" | "budget" | "tier" | "timeout" | "resources")) => own,
        _ => &shown,
    };
    if matches!(key, "resources" | "target.resources") {
        return Ok(resource_binding(loaded, target, &target_def.value, shown));
    }
    let Some(setting) = setting_of(key) else {
        return Err(Diagnostic::error(
            &codes::config::UNKNOWN_OPTION,
            format!("no target setting is called `{shown}`"),
        )
        .into());
    };
    let def = &target_def.value;
    let refused =
        refusal(def, setting, key, target).map(|why| format!("{shown} does not apply to {why}"));
    let trail = match refused {
        Some(_) => Trail::default(),
        None => trail(&Resolver::new(&loaded.layers), target, def, setting, key),
    };
    Ok(explanation(shown, target, refused, trail))
}

fn resource_binding(
    loaded: &Loaded,
    target: &str,
    def: &TargetDef,
    key: String,
) -> TargetExplanation {
    let applies = def.runner.runs_tests() && def.rung == crate::select::Rung::Test;
    let trail = if applies {
        Resolver::new(&loaded.layers)
            .resolve(&crate::config::build::join::Spec {
                named_path: Some(&["target", target, "resources"]),
                built_in: Some(serde_json::json!([])),
                in_pass_key: true,
                ..Default::default()
            })
            .1
    } else {
        Trail::default()
    };
    explanation(
        key,
        target,
        (!applies).then(|| "only test leaves take resources".into()),
        trail,
    )
}

fn explanation(
    key: String,
    target: &str,
    refused: Option<String>,
    trail: Trail,
) -> TargetExplanation {
    TargetExplanation {
        key,
        target: target.to_owned(),
        applies: refused.is_none(),
        not_applicable_reason: refused,
        value: trail.value,
        winner: trail.winner,
        losers: trail.losers,
        reason: trail.reason,
        built_in: trail.built_in,
        in_pass_key: trail.in_pass_key,
        in_group_key: trail.in_group_key,
    }
}

/// The target setting a key names.
fn setting_of(key: &str) -> Option<TargetSetting> {
    use TargetSetting as S;
    Some(match key {
        "parallel" | "target.parallel" => S::Parallel,
        key if is_wide_parallel_key(key) => S::Parallel,
        "test.budget"
        | "rust.test.budget"
        | "go.test.budget"
        | "python.test.budget"
        | "typescript.test.budget"
        | "budget"
        | "target.budget" => S::Budget,
        "general.tier" | "tier" | "target.tier" => S::Tier,
        "timeout" | "target.timeout" => S::Timeout,
        "test.fail-fast" => S::FailFast,
        "general.show-insights" => S::ShowInsights,
        "rust.test.build-once" => S::RustBuildOnce,
        "rust.test.one-target" => S::RustOneTarget,
        "rust.all-targets" | "rust.lint.all-targets" | "rust.typecheck.all-targets" => {
            S::RustClippyAllTargets
        }
        "rust.no-deps" | "rust.lint.no-deps" | "rust.typecheck.no-deps" => S::RustClippyNoDeps,
        "python.typecheck.mypy.incremental" => S::MypyIncremental,
        _ => match key.strip_prefix(PROFILE_PACKAGES) {
            Some(rest) => {
                let (crate_name, field) = rest.rsplit_once('.')?;
                let known = !crate_name.is_empty() && PACKAGE_PROFILE_FIELDS.contains(&field);
                return known.then_some(S::RustProfilePackage);
            }
            None => PROFILE_SETTINGS.iter().find(|(_, k)| *k == key)?.0,
        },
    })
}

/// Which target the setting does not apply to and why, as the end of that sentence, or `None`
/// when the target reads it.
fn refusal(def: &TargetDef, setting: TargetSetting, key: &str, target: &str) -> Option<String> {
    use TargetSetting as S;
    let runner = def.runner;
    let reads = match setting {
        S::Tier | S::ShowInsights => true,
        S::Timeout => runner != Runner::Parts,
        S::FailFast => runner.tool().is_none(),
        S::MypyIncremental => runner == Runner::Mypy,
        S::RustClippyAllTargets | S::RustClippyNoDeps => runner == Runner::Clippy,
        S::Parallel => return parallel_refusal(def, key, target),
        S::Budget => match key {
            "test.budget" if runner == Runner::Command && !reports_cases(def) => {
                return Some(format!(
                    "command target {target} without junit or per-file; set [target.{target}] budget directly"
                ));
            }
            "budget" | "target.budget" => runner.runs_tests(),
            _ => names(wide_budget_paths(runner), key),
        },
        _ => runner == Runner::Rust,
    };
    if !reads {
        return Some(other_runner(target, runner));
    }
    match setting {
        S::RustClippyAllTargets | S::RustClippyNoDeps => other_rung(def, key, target),
        _ if key.starts_with("rust.test.profile.") && def.profile.is_some() => {
            Some(format!("target {target}, which sets its own Cargo profile"))
        }
        _ => None,
    }
}

fn parallel_refusal(def: &TargetDef, key: &str, target: &str) -> Option<String> {
    let runner = def.runner;
    if runner == Runner::Mypy {
        return Some(format!("target {target}: mypy runs on one thread"));
    }
    if runner == Runner::Clippy
        && let Some(why) = other_rung(def, key, target)
    {
        return Some(why);
    }
    let wide = wide_parallel_paths(runner, def.rung);
    let reads = if matches!(key, "parallel" | "target.parallel") {
        match wide.first() {
            Some(path) if runner.tool().is_some() => {
                return Some(format!(
                    "target {target}, which takes no `parallel` of its own; it reads {}",
                    path.join(".")
                ));
            }
            _ => runner.runs_tests(),
        }
    } else {
        names(wide, key)
    };
    (!reads).then(|| other_runner(target, runner))
}

fn other_runner(target: &str, runner: Runner) -> String {
    format!("target {target}, whose runner is \"{}\"", runner.name())
}

/// The answer for a lint key asked of a typecheck target, or the other way round.
fn other_rung(def: &TargetDef, key: &str, target: &str) -> Option<String> {
    let category = key.strip_prefix("rust.").unwrap_or(key);
    let expected = if category.starts_with("lint.") {
        Rung::Lint
    } else if category.starts_with("typecheck.") {
        Rung::Typecheck
    } else {
        return None;
    };
    (def.rung != expected).then(|| format!("target {target}, whose rung is {:?}", def.rung))
}
