//! What a target's settings, and whether the run asked for a trace, decide about reusing its pass
//! before anything runs. The lookup starts from it, and the run uses it to take its checkout
//! exclusively only when some selected target could reuse a pass at all.

use super::{Proof, steps};
use crate::commands::run::ordinary_cache::{ambient_environment, declared};
use fastgate_config::{Loaded, RunKind};
use fastgate_run::session::CommandEnvironment;
use std::ffi::OsString;

/// Why a target that declares no inputs reuses nothing in a run that did not ask for a trace. Its
/// pass is keyed by a traced run, and a trace changes how a program that uses ptrace runs.
const UNTRACED: &str = "the target declares no cache-inputs, so its \
     pass needs a traced run, which only --cache or deterministic-apart-from-traced-inputs asks for";

/// A target, or one of its parts, whose settings allow a pass to be reused.
pub(super) struct Eligible<'a> {
    pub proof: Proof,
    pub program: Option<&'a str>,
    pub preparation: steps::Inputs<'a>,
    pub uses_declared: bool,
    pub needs_grant: bool,
    pub environment: Vec<(OsString, OsString)>,
}

/// Whether any of `targets`, or any part of one, has settings that allow a pass to be reused.
/// `trace` says whether the run may trace a target that declares no inputs.
pub(in crate::commands::run) fn any(loaded: &Loaded, targets: &[String], trace: bool) -> bool {
    targets.iter().any(|target| match &loaded.config.runs[target].kind {
        RunKind::Parts(parts) => parts
            .iter()
            .any(|part| check(loaded, target, Some(part), trace).is_ok()),
        _ => check(loaded, target, None, trace).is_ok(),
    })
}

/// The settings of `target`, or of its `part`, that a pass's proof needs, or why they rule it out.
pub(super) fn check<'a>(
    loaded: &'a Loaded,
    target: &str,
    part: Option<&str>,
    trace: bool,
) -> Result<Eligible<'a>, String> {
    let leaf = part.unwrap_or(target);
    let run = &loaded.config.runs[leaf];
    let parent = &loaded.config.runs[target];
    let (proof, program) = match &run.kind {
        RunKind::Command { argv, junit, .. } => {
            let proof = if *junit { Proof::Junit } else { Proof::Command };
            (proof, argv.first().map(String::as_str))
        }
        RunKind::Nextest(_) | RunKind::CargoTest(_) => (Proof::Compiled, Some("cargo")),
        RunKind::Go(_) => (Proof::Go, Some("go")),
        _ => return Err("this runner has no reusable whole-command verdict".into()),
    };
    let preparation = steps::inputs(loaded, parent, run)?;
    let uses_declared = declared(loaded, target) || declared(loaded, leaf);
    let needs_grant = proof.needs_grant() || !preparation.needs.is_empty();
    settings_refusal(proof, &preparation, uses_declared, needs_grant && part.is_some(), run)?;
    if !uses_declared && !trace {
        return Err(UNTRACED.into());
    }
    let environment = environment(loaded, leaf, part.is_none())?;
    if matches!(proof, Proof::Go) && !go_environment(&environment) {
        return Err(
            "Go reuse requires GOENV=off, GOTOOLCHAIN=local and no GOFLAGS executor".into(),
        );
    }
    Ok(Eligible {
        proof,
        program,
        preparation,
        uses_declared,
        needs_grant,
        environment,
    })
}

fn settings_refusal(
    proof: Proof,
    preparation: &steps::Inputs<'_>,
    uses_declared: bool,
    granted_part: bool,
    run: &fastgate_config::Run,
) -> Result<(), &'static str> {
    if !preparation.needs.is_empty() && !uses_declared {
        return Err("targets with needed prepare steps require declared inputs");
    }
    if proof.needs_artifacts() && !run.wrap.is_empty() {
        return Err("a custom wrapper controls the effective compiler environment");
    }
    if granted_part {
        return Err("a part requires a grant before its passing result can be verified");
    }
    if proof.needs_artifacts() && !uses_declared {
        // A warm Cargo build does not reread every source that produced its existing binary.
        return Err("compiled results require declared build and test inputs");
    }
    Ok(())
}

fn go_environment(environment: &[(OsString, OsString)]) -> bool {
    let get = |name| {
        environment
            .iter()
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| value.to_str())
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => return false,
    };
    get("GOENV") == Some("off")
        && get("GOTOOLCHAIN") == Some("local")
        && get("GOFLAGS").is_none_or(|flags| !flags.contains("-exec"))
        && get("GOOS").is_none_or(|os| os.is_empty() || os == std::env::consts::OS)
        && get("GOARCH").is_none_or(|target| target.is_empty() || target == arch)
}

fn environment(
    loaded: &Loaded,
    target: &str,
    standalone: bool,
) -> Result<Vec<(OsString, OsString)>, &'static str> {
    if standalone
        && let Some(declared) = CommandEnvironment::for_target(&loaded.config, target, &loaded.root)
    {
        return declared
            .stable()
            .map(|env| {
                env.into_iter()
                    .map(|(name, value)| (name.into(), value.into()))
                    .collect()
            })
            .ok_or("the target has no stable cacheable command environment");
    }
    let mut environment: std::collections::BTreeMap<OsString, OsString> =
        ambient_environment().collect();
    environment.extend(
        loaded.config.runs[target]
            .env
            .iter()
            .map(|(name, value)| (OsString::from(name), OsString::from(value))),
    );
    Ok(environment.into_iter().collect())
}

/// Why `target`'s settings allow no reuse: its own reason, or for a target in parts, its first
/// part's. Asked only when [`any`] found no target whose settings allow it.
pub(in crate::commands::run) fn why_not(loaded: &Loaded, target: &str, trace: bool) -> String {
    let why = match &loaded.config.runs[target].kind {
        RunKind::Parts(parts) => parts
            .iter()
            .find_map(|part| check(loaded, target, Some(part), trace).err()),
        _ => check(loaded, target, None, trace).err(),
    };
    why.unwrap_or_else(|| crate::runview::cache::NOT_ELIGIBLE.into())
}
