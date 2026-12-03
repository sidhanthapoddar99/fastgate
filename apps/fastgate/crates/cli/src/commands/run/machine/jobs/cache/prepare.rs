//! Select the recipe and the evidence that can verify a pass.

use super::eligible::Shape;
use super::lookup::{Caller, Source};
use super::{Proof, Recording, Work, steps};
use crate::commands::run::ordinary_cache::declared;
use declared::{Declared, ExtraInputs, RustInputs};
use fastgate_cache::ordinary::{Attempt, Lookup, Results};
use fastgate_config::{Loaded, RunKind};
use std::ffi::OsString;

/// Why a target with no declared inputs reuses nothing after a trace that could not be completed.
pub(super) const UNTRACEABLE: &str = "an earlier trace of this target was incomplete, and it \
     declares no inputs; set cache-inputs to reuse its pass";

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
    let rate = if let Some(samples) = source.work.gate_samples {
        let points = if samples.contains(target) { 10_000 } else { 0 };
        fastgate_cache::ordinary::SampleRate::from_basis_points(points)
            .expect("sampling endpoints are valid")
    } else {
        source.rate?
    };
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
    let environment =
        shape.environment_for_reuse(loaded, part, source.work.trace_undeclared, &source.ambient)?;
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
    if !shape.uses_declared {
        if results.trace_incomplete(&traced) {
            // Tracked files alone cannot prove a verdict that may depend on ignored inputs.
            return Err(UNTRACEABLE.into());
        }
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
