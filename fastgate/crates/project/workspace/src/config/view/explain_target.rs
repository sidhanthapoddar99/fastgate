//! `fastgate config explain <target> <key>`: explains which layer and table won a setting for a
//! specific target, and every value that lost with its reason.

use crate::config::build::join::{
    Loser, Place, Resolver, Spec, is_wide_threads_key, names, wide_budget_paths,
    wide_clippy_all_targets_paths, wide_clippy_no_deps_paths, wide_threads_paths,
};
use crate::config::build::settings::TargetSetting;
use crate::config::keys::project::{Rung, Runner, Tier};
use crate::config::keys::target::TargetDef;
use crate::config::load::{Loaded, migrate};
use fastgate_diag::{Diagnostic, codes};
use serde::Serialize;
use serde_json::{Value, json};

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
    let canonical = migrate::canonical_key(raw_key).unwrap_or_else(|| raw_key.to_owned());
    let key = normalize_target_key(&canonical, target);
    let resolver = Resolver::new(&loaded.layers);
    resolve_for_target(&resolver, target, &target_def.value, key, &canonical)
}

fn normalize_target_key<'a>(key: &'a str, target: &str) -> &'a str {
    let prefix = format!("target.{target}.");
    match key.strip_prefix(&prefix) {
        Some("threads") => "target.threads",
        Some("budget") => "target.budget",
        Some("tier") => "target.tier",
        Some("timeout") => "target.timeout",
        _ => key,
    }
}

fn resolve_for_target(
    resolver: &Resolver,
    target: &str,
    def: &TargetDef,
    key: &str,
    shown: &str,
) -> fastgate_diag::Result<TargetExplanation> {
    match key {
        "threads" | "target.threads" => Ok(explain_threads(resolver, target, def, key, shown)),
        key if is_wide_threads_key(key) => Ok(explain_threads(resolver, target, def, key, shown)),
        "test.budget" | "rust.test.budget" | "go.test.budget" | "budget" | "target.budget" => {
            Ok(explain_budget(resolver, target, def, key, shown))
        }
        "general.tier" | "tier" | "target.tier" => {
            let named = ["target", target, "tier"];
            let part = TargetSetting::Tier.participation(def);
            Ok(resolve_one(
                resolver,
                shown,
                target,
                Spec {
                    named_path: Some(&named),
                    wide_paths: &[&["general", "tier"]],
                    built_in: Some(json!("fast")),
                    in_pass_key: part.in_pass_key,
                    in_group_key: part.in_group_key,
                },
            ))
        }
        "timeout" | "target.timeout" => Ok(explain_timeout(resolver, target, def, shown)),
        "test.fail-fast" => Ok(explain_fail_fast(resolver, target, def, shown)),
        "general.show-insights" => {
            let part = TargetSetting::ShowInsights.participation(def);
            Ok(resolve_wide(
                resolver,
                shown,
                target,
                &["general", "show-insights"],
                Some(json!(true)),
                part.in_pass_key,
                part.in_group_key,
            ))
        }
        "rust.test.build-once" => Ok(explain_rust_only(
            resolver,
            target,
            def,
            shown,
            &["rust", "test", "build-once"],
            Some(json!(true)),
            TargetSetting::RustBuildOnce,
        )),
        "rust.test.one-target" => Ok(explain_rust_only(
            resolver,
            target,
            def,
            shown,
            &["rust", "test", "one-target"],
            Some(json!("alone")),
            TargetSetting::RustOneTarget,
        )),
        "rust.test.profile.opt-level" => Ok(explain_rust_profile(
            resolver,
            target,
            def,
            shown,
            "opt-level",
            TargetSetting::RustProfileOptLevel,
        )),
        "rust.test.profile.debug" => Ok(explain_rust_profile(
            resolver,
            target,
            def,
            shown,
            "debug",
            TargetSetting::RustProfileDebug,
        )),
        "rust.test.profile.incremental" => Ok(explain_rust_profile(
            resolver,
            target,
            def,
            shown,
            "incremental",
            TargetSetting::RustProfileIncremental,
        )),
        "rust.test.profile.codegen-units" => Ok(explain_rust_profile(
            resolver,
            target,
            def,
            shown,
            "codegen-units",
            TargetSetting::RustProfileCodegenUnits,
        )),
        "rust.test.profile.split-debuginfo" => Ok(explain_rust_profile(
            resolver,
            target,
            def,
            shown,
            "split-debuginfo",
            TargetSetting::RustProfileSplitDebuginfo,
        )),
        "rust.test.profile.dependencies.opt-level" => Ok(explain_rust_profile_deps(
            resolver,
            target,
            def,
            shown,
            "opt-level",
            false,
            TargetSetting::RustProfileDepsOptLevel,
        )),
        "rust.test.profile.dependencies.debug" => Ok(explain_rust_profile_deps(
            resolver,
            target,
            def,
            shown,
            "debug",
            true,
            TargetSetting::RustProfileDepsDebug,
        )),
        "rust.test.profile.dependencies.codegen-units" => Ok(explain_rust_profile_deps(
            resolver,
            target,
            def,
            shown,
            "codegen-units",
            false,
            TargetSetting::RustProfileDepsCodegenUnits,
        )),
        "rust.test.profile.dependencies.split-debuginfo" => Ok(explain_rust_profile_deps(
            resolver,
            target,
            def,
            shown,
            "split-debuginfo",
            true,
            TargetSetting::RustProfileDepsSplitDebuginfo,
        )),
        "rust.all-targets" | "rust.lint.all-targets" | "rust.typecheck.all-targets" => Ok(
            explain_rust_clippy(resolver, target, def, key, shown, ClippyKey::AllTargets),
        ),
        "rust.no-deps" | "rust.lint.no-deps" | "rust.typecheck.no-deps" => Ok(explain_rust_clippy(
            resolver,
            target,
            def,
            key,
            shown,
            ClippyKey::NoDeps,
        )),
        "python.typecheck.mypy.incremental" => {
            if def.runner != Runner::Mypy {
                return Ok(not_applicable_runner(shown, target, def.runner));
            }
            let part = TargetSetting::MypyIncremental.participation(def);
            Ok(resolve_wide(
                resolver,
                shown,
                target,
                &["python", "typecheck", "mypy", "incremental"],
                Some(json!(false)),
                part.in_pass_key,
                part.in_group_key,
            ))
        }
        other => {
            if let Some(exp) = explain_rust_profile_package(resolver, target, def, other, shown) {
                return Ok(exp);
            }
            Err(Diagnostic::error(
                &codes::config::UNKNOWN_OPTION,
                format!("no target setting is called `{shown}`"),
            )
            .into())
        }
    }
}

fn explain_threads(
    resolver: &Resolver,
    target: &str,
    def: &TargetDef,
    key: &str,
    shown: &str,
) -> TargetExplanation {
    let runner = def.runner;
    match runner {
        Runner::Mypy | Runner::Rustfmt => {
            return not_applicable(
                shown,
                target,
                format!(
                    "{shown} does not apply to target {target}: {} has no thread setting",
                    runner_name(runner)
                ),
            );
        }
        Runner::Clippy => {
            if let Some(other) = wrong_rung(target, def, key, shown) {
                return other;
            }
        }
        _ => {}
    }
    let wide = wide_threads_paths(runner, def.rung);
    let applies = match key {
        "threads" | "target.threads" => {
            let own = matches!(runner, Runner::Rust | Runner::Go | Runner::Command);
            if let (false, Some(path)) = (own, wide.first()) {
                return not_applicable(
                    shown,
                    target,
                    format!(
                        "{shown} does not apply to target {target}, which takes no threads of its own; its ceiling is {}",
                        path.join(".")
                    ),
                );
            }
            own
        }
        _ => names(wide, key),
    };
    if !applies {
        return not_applicable_runner(shown, target, runner);
    }
    let named = ["target", target, "threads"];
    let part = TargetSetting::Threads.participation(def);
    resolve_one(
        resolver,
        shown,
        target,
        Spec {
            named_path: Some(&named),
            wide_paths: wide,
            built_in: None,
            in_pass_key: part.in_pass_key,
            in_group_key: part.in_group_key,
        },
    )
}

fn explain_budget(
    resolver: &Resolver,
    target: &str,
    def: &TargetDef,
    key: &str,
    shown: &str,
) -> TargetExplanation {
    let runner = def.runner;
    let per_case = matches!(runner, Runner::Rust | Runner::Go)
        || (runner == Runner::Command
            && (def.per_file.is_some() || def.junit.as_ref().is_some_and(|j| j.value)));
    match key {
        "rust.test.budget" if runner != Runner::Rust => {
            return not_applicable_runner(shown, target, runner);
        }
        "go.test.budget" if runner != Runner::Go => {
            return not_applicable_runner(shown, target, runner);
        }
        "test.budget" if !per_case => {
            if runner == Runner::Command {
                return not_applicable(
                    shown,
                    target,
                    format!(
                        "{shown} does not apply to command target {target} without junit or per-file; set [target.{target}] budget directly"
                    ),
                );
            }
            return not_applicable_runner(shown, target, runner);
        }
        _ if !matches!(runner, Runner::Rust | Runner::Go | Runner::Command) => {
            return not_applicable_runner(shown, target, runner);
        }
        _ => {}
    }
    let named = ["target", target, "budget"];
    let wide = if per_case {
        wide_budget_paths(runner)
    } else {
        &[]
    };
    let tier = def.tier.unwrap_or_else(|| resolver.tier());
    let built_in = (per_case && tier == Tier::Fast).then(|| json!("30s"));
    let part = TargetSetting::Budget.participation(def);
    resolve_one(
        resolver,
        shown,
        target,
        Spec {
            named_path: Some(&named),
            wide_paths: wide,
            built_in,
            in_pass_key: part.in_pass_key,
            in_group_key: part.in_group_key,
        },
    )
}

fn explain_timeout(
    resolver: &Resolver,
    target: &str,
    def: &TargetDef,
    shown: &str,
) -> TargetExplanation {
    if def.runner == Runner::Parts {
        return not_applicable_runner(shown, target, def.runner);
    }
    let named = ["target", target, "timeout"];
    let part = TargetSetting::Timeout.participation(def);
    resolve_one(
        resolver,
        shown,
        target,
        Spec {
            named_path: Some(&named),
            wide_paths: &[],
            built_in: Some(json!("60m")),
            in_pass_key: part.in_pass_key,
            in_group_key: part.in_group_key,
        },
    )
}

fn explain_fail_fast(
    resolver: &Resolver,
    target: &str,
    def: &TargetDef,
    shown: &str,
) -> TargetExplanation {
    let runner = def.runner;
    if !matches!(
        runner,
        Runner::Rust | Runner::Go | Runner::Command | Runner::Parts
    ) {
        return not_applicable_runner(shown, target, runner);
    }
    let part = TargetSetting::FailFast.participation(def);
    resolve_wide(
        resolver,
        shown,
        target,
        &["test", "fail-fast"],
        Some(json!(true)),
        part.in_pass_key,
        part.in_group_key,
    )
}

fn explain_rust_only(
    resolver: &Resolver,
    target: &str,
    def: &TargetDef,
    shown: &str,
    path: &[&str],
    built_in: Option<Value>,
    setting: TargetSetting,
) -> TargetExplanation {
    if def.runner != Runner::Rust {
        return not_applicable_runner(shown, target, def.runner);
    }
    let part = setting.participation(def);
    resolve_wide(
        resolver,
        shown,
        target,
        path,
        built_in,
        part.in_pass_key,
        part.in_group_key,
    )
}

fn explain_rust_profile(
    resolver: &Resolver,
    target: &str,
    def: &TargetDef,
    shown: &str,
    field: &str,
    setting: TargetSetting,
) -> TargetExplanation {
    if def.runner != Runner::Rust {
        return not_applicable_runner(shown, target, def.runner);
    }
    if def.profile.is_some() {
        return not_applicable(
            shown,
            target,
            format!("{shown} does not apply to target {target}, which sets its own Cargo profile"),
        );
    }
    let path = ["rust", "test", "profile", field];
    let part = setting.participation(def);
    resolve_wide(
        resolver,
        shown,
        target,
        &path,
        (field == "debug").then(|| json!(0)),
        part.in_pass_key,
        part.in_group_key,
    )
}

fn explain_rust_profile_deps(
    resolver: &Resolver,
    target: &str,
    def: &TargetDef,
    shown: &str,
    field: &str,
    inherits_base: bool,
    setting: TargetSetting,
) -> TargetExplanation {
    if def.runner != Runner::Rust {
        return not_applicable_runner(shown, target, def.runner);
    }
    if def.profile.is_some() {
        return not_applicable(
            shown,
            target,
            format!("{shown} does not apply to target {target}, which sets its own Cargo profile"),
        );
    }
    let dep_path = ["rust", "test", "profile", "dependencies", field];
    let base_path = ["rust", "test", "profile", field];
    let part = setting.participation(def);
    let wide: &[&[&str]] = if inherits_base {
        &[&dep_path, &base_path]
    } else {
        &[&dep_path]
    };
    resolve_one(
        resolver,
        shown,
        target,
        Spec {
            named_path: None,
            wide_paths: wide,
            built_in: (field == "debug").then(|| json!(0)),
            in_pass_key: part.in_pass_key,
            in_group_key: part.in_group_key,
        },
    )
}

fn explain_rust_profile_package(
    resolver: &Resolver,
    target: &str,
    def: &TargetDef,
    key: &str,
    shown: &str,
) -> Option<TargetExplanation> {
    let rest = key.strip_prefix("rust.test.profile.package.")?;
    let (crate_name, field) = rest.rsplit_once('.')?;
    if crate_name.is_empty()
        || !matches!(
            field,
            "opt-level" | "debug" | "codegen-units" | "split-debuginfo"
        )
    {
        return None;
    }
    if def.runner != Runner::Rust {
        return Some(not_applicable_runner(shown, target, def.runner));
    }
    if def.profile.is_some() {
        return Some(not_applicable(
            shown,
            target,
            format!("{shown} does not apply to target {target}, which sets its own Cargo profile"),
        ));
    }
    let named = ["rust", "test", "profile", "package", crate_name, field];
    let part = TargetSetting::RustProfilePackage.participation(def);
    Some(resolve_one(
        resolver,
        shown,
        target,
        Spec {
            named_path: Some(&named),
            wide_paths: &[],
            built_in: None,
            in_pass_key: part.in_pass_key,
            in_group_key: part.in_group_key,
        },
    ))
}

/// The answer for a lint key asked of a typecheck target, or the other way round.
fn wrong_rung(target: &str, def: &TargetDef, key: &str, shown: &str) -> Option<TargetExplanation> {
    let category = key.strip_prefix("rust.").unwrap_or(key);
    let expected = if category.starts_with("lint.") {
        Rung::Lint
    } else if category.starts_with("typecheck.") {
        Rung::Typecheck
    } else {
        return None;
    };
    (def.rung != expected).then(|| {
        not_applicable(
            shown,
            target,
            format!(
                "{shown} does not apply to target {target}, whose rung is {:?}",
                def.rung
            ),
        )
    })
}

#[derive(Clone, Copy)]
enum ClippyKey {
    AllTargets,
    NoDeps,
}

fn explain_rust_clippy(
    resolver: &Resolver,
    target: &str,
    def: &TargetDef,
    key: &str,
    shown: &str,
    kind: ClippyKey,
) -> TargetExplanation {
    if def.runner != Runner::Clippy {
        return not_applicable_runner(shown, target, def.runner);
    }
    if let Some(other) = wrong_rung(target, def, key, shown) {
        return other;
    }
    let (wide_paths, built_in, setting) = match kind {
        ClippyKey::AllTargets => (
            wide_clippy_all_targets_paths(def.rung),
            Some(json!(true)),
            TargetSetting::RustClippyAllTargets,
        ),
        ClippyKey::NoDeps => (
            wide_clippy_no_deps_paths(def.rung),
            Some(json!(true)),
            TargetSetting::RustClippyNoDeps,
        ),
    };
    let part = setting.participation(def);
    resolve_one(
        resolver,
        shown,
        target,
        Spec {
            named_path: None,
            wide_paths,
            built_in,
            in_pass_key: part.in_pass_key,
            in_group_key: part.in_group_key,
        },
    )
}

fn resolve_wide(
    resolver: &Resolver,
    shown: &str,
    target: &str,
    path: &[&str],
    built_in: Option<Value>,
    in_pass_key: bool,
    in_group_key: bool,
) -> TargetExplanation {
    resolve_one(
        resolver,
        shown,
        target,
        Spec {
            named_path: None,
            wide_paths: &[path],
            built_in,
            in_pass_key,
            in_group_key,
        },
    )
}

fn resolve_one(resolver: &Resolver, key: &str, target: &str, spec: Spec<'_>) -> TargetExplanation {
    let (_, trail) = resolver.resolve(&spec);
    TargetExplanation {
        key: key.to_owned(),
        target: target.to_owned(),
        applies: true,
        not_applicable_reason: None,
        value: trail.value,
        winner: trail.winner,
        losers: trail.losers,
        reason: trail.reason,
        built_in: trail.built_in,
        in_pass_key: trail.in_pass_key,
        in_group_key: trail.in_group_key,
    }
}

fn not_applicable_runner(key: &str, target: &str, runner: Runner) -> TargetExplanation {
    not_applicable(
        key,
        target,
        format!(
            "{key} does not apply to target {target}, whose runner is \"{}\"",
            runner_name(runner)
        ),
    )
}

fn not_applicable(key: &str, target: &str, reason: String) -> TargetExplanation {
    TargetExplanation {
        key: key.to_owned(),
        target: target.to_owned(),
        applies: false,
        not_applicable_reason: Some(reason),
        value: None,
        winner: None,
        losers: Vec::new(),
        reason: None,
        built_in: None,
        in_pass_key: false,
        in_group_key: false,
    }
}

fn runner_name(runner: Runner) -> &'static str {
    match runner {
        Runner::Command => "command",
        Runner::Rust => "rust",
        Runner::Go => "go",
        Runner::Parts => "parts",
        Runner::Ruff => "ruff",
        Runner::Oxlint => "oxlint",
        Runner::Oxfmt => "oxfmt",
        Runner::Mypy => "mypy",
        Runner::Ty => "ty",
        Runner::Tsc => "tsc",
        Runner::Clippy => "clippy",
        Runner::Rustfmt => "rustfmt",
    }
}
