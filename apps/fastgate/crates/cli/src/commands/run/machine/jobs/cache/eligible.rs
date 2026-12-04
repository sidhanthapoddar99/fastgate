//! What a target's settings, and whether the run asked for a trace, decide about reusing its pass
//! before anything runs. The lookup starts from it, and the run uses it to take its checkout
//! exclusively only when some selected target could reuse a pass at all.

use super::{Proof, steps};
use crate::commands::run::ordinary_cache::{ambient_environment, declared};
use fastgate_config::{Loaded, Run, RunKind};
use fastgate_run::session::CommandEnvironment;
use std::ffi::OsString;

/// Why a target that declares no inputs reuses nothing in a run that did not ask for a trace. Its
/// pass is keyed by a traced run, and a trace changes how a program that uses ptrace runs.
const UNTRACED: &str = "the target declares no cache-inputs, so its \
     pass needs a traced run, which only --cache or deterministic-apart-from-traced-inputs asks for";

/// What a target's runner can prove, read from its configuration alone.
pub(super) struct Shape<'a> {
    pub(super) leaf: &'a str,
    pub(super) run: &'a Run,
    pub(super) parent: &'a Run,
    pub(super) proof: Proof,
    pub(super) program: Option<&'a str>,
    pub(super) preparation: steps::Inputs<'a>,
    pub(super) uses_declared: bool,
}

impl<'a> Shape<'a> {
    pub(super) fn of(
        loaded: &'a Loaded,
        target: &'a str,
        part: Option<&'a str>,
    ) -> Result<Self, String> {
        let leaf = part.unwrap_or(target);
        let run = &loaded.config.runs[leaf];
        let parent = &loaded.config.runs[target];
        let (proof, program) = match &run.kind {
            RunKind::Command {
                presubmit: Some(fastgate_config::CommandPresubmit::Smoke(_)),
                ..
            } => {
                return Err(
                    "a command presubmit smoke run cannot reuse a whole-target verdict".into(),
                );
            }
            RunKind::Command { argv, junit, .. } => {
                let proof = if *junit { Proof::Junit } else { Proof::Command };
                (proof, argv.first().map(String::as_str))
            }
            RunKind::Nextest(_) | RunKind::CargoTest(_) => (Proof::Compiled, Some("cargo")),
            RunKind::Go(_) => (Proof::Go, Some("go")),
            _ => return Err("this runner has no reusable whole-command verdict".into()),
        };
        Ok(Self {
            leaf,
            run,
            parent,
            proof,
            program,
            preparation: steps::inputs(loaded, parent, run)?,
            uses_declared: declared(loaded, target) || declared(loaded, leaf),
        })
    }

    /// What only a queue grant can verify, because its key includes the admitted environment.
    pub(super) fn grant(&self) -> Option<&'static str> {
        match self.proof {
            Proof::Junit => Some("a JUnit report"),
            Proof::Compiled => Some("compiled test executables"),
            Proof::Go => Some("Go test executables"),
            Proof::Command if !self.preparation.needs.is_empty() => Some("a needed prepare step"),
            Proof::Command => None,
        }
    }

    pub(super) fn environment_for_reuse(
        &self,
        loaded: &Loaded,
        part: Option<&str>,
        trace: bool,
        ambient: &[(OsString, OsString)],
    ) -> Result<Vec<(OsString, OsString)>, String> {
        self.refuse(part)?;
        if !self.uses_declared && !trace {
            return Err(UNTRACED.into());
        }
        let environment = environment(loaded, self.leaf, part.is_none(), ambient)?;
        if matches!(self.proof, Proof::Go) && !go_environment(&environment) {
            return Err(
                "Go reuse requires GOENV=off, GOTOOLCHAIN=local and no GOFLAGS executor".into(),
            );
        }
        Ok(environment)
    }

    fn refuse(&self, part: Option<&str>) -> Result<(), String> {
        let why = if !self.preparation.needs.is_empty() && !self.uses_declared {
            "targets with needed prepare steps require declared inputs"
        } else if self.proof.needs_artifacts() && !self.run.wrap.is_empty() {
            "a custom wrapper controls the effective compiler environment"
        } else if self.grant().is_some() && part.is_some() {
            "a part requires a grant before its passing result can be verified"
        } else if self.proof.needs_artifacts() && !self.uses_declared {
            // A warm Cargo build does not reread every source that produced its existing binary.
            "compiled results require declared build and test inputs"
        } else {
            return Ok(());
        };
        Err(why.into())
    }
}

/// Whether any of `targets`, or any part of one, has settings that allow a pass to be reused.
/// `trace` says whether the run may trace a target that declares no inputs.
pub(in crate::commands::run) fn any(loaded: &Loaded, targets: &[String], trace: bool) -> bool {
    let ambient: Vec<_> = ambient_environment().collect();
    targets
        .iter()
        .any(|target| match &loaded.config.runs[target].kind {
            RunKind::PerFile(_) => super::tree::enabled(loaded),
            RunKind::Parts(parts) => parts
                .iter()
                .any(|part| check(loaded, target, Some(part), trace, &ambient).is_ok()),
            _ => check(loaded, target, None, trace, &ambient).is_ok(),
        })
}

fn check(
    loaded: &Loaded,
    target: &str,
    part: Option<&str>,
    trace: bool,
    ambient: &[(OsString, OsString)],
) -> Result<(), String> {
    if part.is_none()
        && super::tree::enabled(loaded)
        && matches!(loaded.config.runs[target].kind, RunKind::Nextest(_))
    {
        return super::tree::rust_eligible(loaded, target, trace);
    }
    Shape::of(loaded, target, part)?.environment_for_reuse(loaded, part, trace, ambient)?;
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

/// A target's declared stable environment, or else `ambient` with the target's own settings.
fn environment(
    loaded: &fastgate_config::Loaded,
    target: &str,
    standalone: bool,
    ambient: &[(OsString, OsString)],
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
        ambient.iter().cloned().collect();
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
    let ambient: Vec<_> = ambient_environment().collect();
    let why = match &loaded.config.runs[target].kind {
        RunKind::Parts(parts) => parts
            .iter()
            .find_map(|part| check(loaded, target, Some(part), trace, &ambient).err()),
        _ => check(loaded, target, None, trace, &ambient).err(),
    };
    why.unwrap_or_else(|| crate::runview::cache::NOT_ELIGIBLE.into())
}
