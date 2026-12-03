//! Select the recipe and the evidence that can verify a pass.

use super::eligible::{self, Eligible};
use super::{Driver, Proof, Recording, Work, steps};
use crate::commands::run::ordinary_cache::{declared, sample_rate};
use declared::{Declared, ExtraInputs, RustInputs};
use fastgate_cache::ordinary::{Lookup, Results};
use fastgate_config::RunKind;

/// Why a target with no declared inputs reuses nothing after a trace that could not be completed.
pub(super) const UNTRACEABLE: &str = "an earlier trace of this target was incomplete, and it \
     declares no inputs; set cache-inputs to reuse its pass";

pub(super) fn prepare(
    driver: &Driver<'_, '_>,
    target: &str,
    part: Option<&str>,
) -> Result<(Recording, Lookup), String> {
    let work = driver.work;
    let loaded = work.loaded;
    let leaf = part.unwrap_or(target);
    let run = &loaded.config.runs[leaf];
    let parent = &loaded.config.runs[target];
    let Eligible {
        proof,
        program,
        preparation,
        uses_declared,
        needs_grant,
        environment,
    } = eligible::check(loaded, target, part, work.trace_undeclared)?;
    let rate = sample_rate()?;
    let results =
        Results::open(driver.home, work.project).map_err(|_| "the results cache is unavailable")?;
    let repo = fastgate_git::Repo::open(&loaded.root).map_err(|why| why.cause)?;
    let prepare_keys: Vec<_> = preparation
        .recipes
        .iter()
        .map(|(name, step)| {
            results.selector(
                &loaded.root,
                &repo.prefix,
                name,
                ["prepare"],
                steps::environment(step),
            )
        })
        .collect();
    let settings = format!(
        "{:?}",
        (part, run, parent, &preparation.recipes, prepare_keys)
    );
    let traced = results.selector(
        &loaded.root,
        &repo.prefix,
        target,
        ["traced", &settings],
        environment.clone(),
    );
    if !uses_declared && results.trace_incomplete(&traced) {
        // The implicit declared set covers tracked files only. A target that reads an ignored
        // file or the network would then reuse a pass that no longer holds, so it stays out.
        return Err(UNTRACEABLE.into());
    }
    let (selector, declared) = if uses_declared {
        let selector = results.selector(
            &loaded.root,
            &repo.prefix,
            target,
            ["declared", &settings],
            environment.clone(),
        );
        let prior = results.prior_inputs(&loaded.root, &selector);
        let tools = program
            .map(str::to_owned)
            .into_iter()
            .chain(run.wrap.first().cloned())
            .chain(external_runner(run))
            .collect();
        let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
        let declared = Declared::start(
            loaded,
            &[target, leaf],
            cwd,
            tools,
            &environment,
            prior,
            ExtraInputs {
                selection_memo: Some(driver.selection_memo.clone()),
                required: preparation.paths,
                prepare_tools: preparation.tools,
                rust: matches!(proof, Proof::Compiled).then(|| RustInputs {
                    environment: environment.clone(),
                    external_nextest: external_runner(run).is_some(),
                    nextest_manifest: match &run.kind {
                        RunKind::Nextest(settings) => Some(settings.build.manifest.clone()),
                        _ => None,
                    },
                }),
            },
        )
        .map_err(|why| why.0)?;
        (selector, Some(Box::new(declared)))
    } else {
        (traced.clone(), None)
    };
    let (attempt, lookup) = if needs_grant {
        (
            results.begin(target).map_err(|why| why.0)?,
            Lookup::Miss("the passing result is checked under the effective queue grant".into()),
        )
    } else if let Some(declared) = &declared {
        results
            .lookup_declared(&loaded.root, target, &selector, rate, declared.inputs())
            .into_attempt()?
    } else {
        results
            .lookup(&loaded.root, target, &selector, rate)
            .into_attempt()?
    };
    Ok((
        Recording {
            results,
            attempt,
            selector,
            traced,
            sampled: None,
            miss: None,
            declared,
            proof,
            needs_grant,
            part: part.map(str::to_owned),
            needs: preparation.needs.into_iter().map(str::to_owned).collect(),
            rate,
        },
        lookup,
    ))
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
