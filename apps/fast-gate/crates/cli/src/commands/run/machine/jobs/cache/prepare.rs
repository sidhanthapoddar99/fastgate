//! Select the recipe and the evidence that can verify a pass.

use super::{Driver, Proof, Recording, Work, steps};
use crate::commands::run::ordinary_cache::{ambient_environment, declared, sample_rate};
use declared::{Declared, ExtraInputs, RustInputs};
use fast_gate_cache::ordinary::{Lookup, Results};
use fast_gate_config::RunKind;
use fast_gate_run::session::CommandEnvironment;
use std::ffi::OsString;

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
    if !preparation.needs.is_empty() && !uses_declared {
        return Err("targets with needed prepare steps require declared inputs".into());
    }
    if proof.needs_artifacts() && !run.wrap.is_empty() {
        return Err("a custom wrapper controls the effective compiler environment".into());
    }
    let needs_grant = proof.needs_grant() || !preparation.needs.is_empty();
    if needs_grant && part.is_some() {
        return Err("a part requires a grant before its passing result can be verified".into());
    }
    if proof.needs_artifacts() && !uses_declared {
        // A warm Cargo build does not reread every source that produced its existing binary.
        return Err("compiled results require declared build and test inputs".into());
    }
    let environment = environment(loaded, leaf, part.is_none())?;
    if matches!(proof, Proof::Go) && !go_environment(&environment) {
        return Err(
            "Go reuse requires GOENV=off, GOTOOLCHAIN=local and no GOFLAGS executor".into(),
        );
    }
    let rate = sample_rate()?;
    let results =
        Results::open(driver.home, work.project).map_err(|_| "the results cache is unavailable")?;
    let repo = fast_gate_git::Repo::open(&loaded.root).map_err(|why| why.cause)?;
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
    let (selector, declared) = if uses_declared || results.trace_incomplete(&traced) {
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
            Lookup::Miss("the passing result is checked under the effective queue grant"),
        )
    } else if let Some(declared) = &declared {
        results
            .lookup_declared(&loaded.root, target, &selector, rate, declared.inputs())
            .into_attempt()
            .map_err(str::to_owned)?
    } else {
        results
            .lookup(&loaded.root, target, &selector, rate)
            .into_attempt()
            .map_err(str::to_owned)?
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

fn external_runner(run: &fast_gate_config::Run) -> Option<String> {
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

fn environment(
    loaded: &fast_gate_config::Loaded,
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
