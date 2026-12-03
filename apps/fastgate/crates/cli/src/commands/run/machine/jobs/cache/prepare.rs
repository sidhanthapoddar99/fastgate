//! Select the recipe and the evidence that can verify a pass.

use super::lookup::{Caller, Source};
use super::{Proof, Recording, Work, steps};
use crate::commands::run::ordinary_cache::declared;
use declared::{Declared, ExtraInputs, RustInputs};
use fastgate_cache::ordinary::{Attempt, Lookup, Results};
use fastgate_config::{Loaded, Run, RunKind};
use fastgate_run::session::CommandEnvironment;
use std::ffi::OsString;

/// What a target's runner can prove, read from its configuration alone.
struct Shape<'a> {
    leaf: &'a str,
    run: &'a Run,
    parent: &'a Run,
    proof: Proof,
    program: Option<&'a str>,
    preparation: steps::Inputs<'a>,
    uses_declared: bool,
}

impl<'a> Shape<'a> {
    fn of(loaded: &'a Loaded, target: &'a str, part: Option<&'a str>) -> Result<Self, String> {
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
    fn grant(&self) -> Option<&'static str> {
        match self.proof {
            Proof::Junit => Some("a JUnit report"),
            Proof::Compiled => Some("compiled test executables"),
            Proof::Go => Some("Go test executables"),
            Proof::Command if !self.preparation.needs.is_empty() => Some("a needed prepare step"),
            Proof::Command => None,
        }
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

/// The keys under which a target's pass is stored.
struct Keys {
    selector: String,
    traced: String,
    declared: Option<Box<Declared>>,
}

pub(super) fn prepare(
    source: &Source<'_, '_>,
    target: &str,
    part: Option<&str>,
) -> Result<(Recording, Lookup), String> {
    let loaded = source.work.loaded;
    let (shape, environment) = classify(loaded, source, target, part)?;
    let rate = source.rate?;
    let open = match source.caller {
        Caller::Worker => Results::open,
        Caller::Batch => Results::open_without_writes,
    };
    let results =
        open(source.home, source.work.project).map_err(|_| "the results cache is unavailable")?;
    let keys = keys(source, &results, target, part, &shape, environment)?;
    let (attempt, lookup) = bind(&results, loaded, target, &shape, &keys, rate)?;
    let needs = shape.preparation.needs.iter();
    Ok((
        Recording {
            results,
            attempt,
            selector: keys.selector,
            traced: keys.traced,
            sampled: None,
            miss: None,
            declared: keys.declared,
            proof: shape.proof,
            needs_grant: shape.grant().is_some(),
            part: part.map(str::to_owned),
            needs: needs.map(|name| (*name).to_owned()).collect(),
            rate,
        },
        lookup,
    ))
}

/// The target's shape and run environment, or why its pass cannot be looked up by this caller.
fn classify<'a>(
    loaded: &'a Loaded,
    source: &Source<'_, '_>,
    target: &'a str,
    part: Option<&'a str>,
) -> Result<(Shape<'a>, Vec<(OsString, OsString)>), String> {
    let shape = Shape::of(loaded, target, part)?;
    if let (Caller::Batch, Some(what)) = (source.caller, shape.grant()) {
        return Err(format!(
            "needs a grant: {what} is keyed by the admitted queue environment"
        ));
    }
    shape.refuse(part)?;
    let environment = environment(loaded, shape.leaf, part.is_none(), &source.ambient)?;
    if matches!(shape.proof, Proof::Go) && !go_environment(&environment) {
        return Err(
            "Go reuse requires GOENV=off, GOTOOLCHAIN=local and no GOFLAGS executor".into(),
        );
    }
    Ok((shape, environment))
}

fn keys(
    source: &Source<'_, '_>,
    results: &Results,
    target: &str,
    part: Option<&str>,
    shape: &Shape<'_>,
    environment: Vec<(OsString, OsString)>,
) -> Result<Keys, String> {
    let loaded = source.work.loaded;
    let repo = fastgate_git::Repo::open(&loaded.root).map_err(|why| why.cause)?;
    let settings = settings(results, loaded, &repo.prefix, part, shape);
    let selector = |kind: &str| {
        results.selector(
            &loaded.root,
            &repo.prefix,
            target,
            [kind, &settings],
            environment.clone(),
        )
    };
    let traced = selector("traced");
    if !shape.uses_declared && !results.trace_incomplete(&traced) {
        return Ok(Keys {
            selector: traced.clone(),
            traced,
            declared: None,
        });
    }
    let selector = selector("declared");
    let prior = results.prior_inputs(&loaded.root, &selector);
    let declared = declare(source, target, shape, &environment, prior)?;
    Ok(Keys {
        selector,
        traced,
        declared: Some(Box::new(declared)),
    })
}

/// Everything about the run's settings that its pass depends on, prepare steps included.
fn settings(
    results: &Results,
    loaded: &Loaded,
    prefix: &str,
    part: Option<&str>,
    shape: &Shape<'_>,
) -> String {
    let recipes = &shape.preparation.recipes;
    let prepare_keys: Vec<_> = recipes
        .iter()
        .map(|(name, step)| {
            let environment = steps::environment(step);
            results.selector(&loaded.root, prefix, name, ["prepare"], environment)
        })
        .collect();
    format!(
        "{:?}",
        (part, shape.run, shape.parent, recipes, prepare_keys)
    )
}

fn declare(
    source: &Source<'_, '_>,
    target: &str,
    shape: &Shape<'_>,
    environment: &[(OsString, OsString)],
    prior: Vec<fastgate_observe::ordinary::InputStamp>,
) -> Result<Declared, String> {
    let loaded = source.work.loaded;
    let run = shape.run;
    let tools = tools(shape);
    let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
    let extra = ExtraInputs {
        selection_memo: Some(source.memo.clone()),
        required: shape.preparation.paths.clone(),
        prepare_tools: shape.preparation.tools.clone(),
        rust: matches!(shape.proof, Proof::Compiled).then(|| RustInputs {
            environment: environment.to_vec(),
            external_nextest: external_runner(run).is_some(),
            nextest_manifest: match &run.kind {
                RunKind::Nextest(settings) => Some(settings.build.manifest.clone()),
                _ => None,
            },
        }),
    };
    Declared::start(
        loaded,
        &[target, shape.leaf],
        cwd,
        tools,
        environment,
        prior,
        extra,
    )
    .map_err(|why| why.0)
}

/// The programs whose versions a declared pass depends on.
fn tools(shape: &Shape<'_>) -> Vec<String> {
    let run = shape.run;
    let program = shape.program.map(str::to_owned);
    program
        .into_iter()
        .chain(run.wrap.first().cloned())
        .chain(external_runner(run))
        .collect()
}

/// Look the pass up, or for a proof that needs a grant, only bind the attempt until admission.
fn bind(
    results: &Results,
    loaded: &Loaded,
    target: &str,
    shape: &Shape<'_>,
    keys: &Keys,
    rate: fastgate_cache::ordinary::SampleRate,
) -> Result<(Attempt, Lookup), String> {
    if shape.grant().is_some() {
        let attempt = results.begin(target).map_err(|why| why.0)?;
        let wait = "the passing result is checked under the effective queue grant";
        return Ok((attempt, Lookup::Miss(wait.into())));
    }
    match &keys.declared {
        Some(declared) => results.lookup_declared(
            &loaded.root,
            target,
            &keys.selector,
            rate,
            declared.inputs(),
        ),
        None => results.lookup(&loaded.root, target, &keys.selector, rate),
    }
    .into_attempt()
}

pub(in crate::commands::run::machine::jobs) fn can_prepare_locally(work: &Work<'_>) -> bool {
    if !work.result_reuse || work.prepare_audit {
        return false;
    }
    let loaded = work.loaded;
    let mut has_prepare = false;
    for target in &work.picked.targets {
        let parent = &loaded.config.runs[target];
        let leaves = match &parent.kind {
            RunKind::Parts(parts) => parts.iter().map(String::as_str).collect(),
            _ => vec![target.as_str()],
        };
        for name in leaves {
            let leaf = &loaded.config.runs[name];
            if parent.needs.is_empty() && leaf.needs.is_empty() {
                continue;
            }
            has_prepare = true;
            if parent.prepare_output.is_some()
                || !(declared(loaded, target) || declared(loaded, name))
                || steps::inputs(loaded, parent, leaf).is_err()
            {
                return false;
            }
        }
    }
    has_prepare
}

fn external_runner(run: &fastgate_config::Run) -> Option<String> {
    matches!(&run.kind, RunKind::Nextest(settings) if !settings.embedded)
        .then(|| "cargo-nextest".into())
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
