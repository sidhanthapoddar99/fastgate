//! What the user hears of a script that builds a name only when it runs, so that every file counts.

use super::{Behind, Look, commands, hidden, look, of_resource, with_depended};
use crate::resource_command::environment;
use fastgate_diag::{Diagnostic, codes::select::COMPUTED_PROGRAM};
use fastgate_workspace::config::Loaded;
use std::collections::BTreeMap;

/// A warning for each recipe and each service without `reads` whose scripts hide what they start.
pub fn check_scripts(loaded: &Loaded) -> Vec<Diagnostic> {
    let blocks = loaded.config.recipes.blocks.iter();
    let blocks: Vec<_> = blocks.filter(|(_, block)| !block.has_reads).collect();
    let services = loaded.project.resource.iter();
    let services: Vec<_> = services.filter(|(_, at)| !at.value.says_reads()).collect();
    if blocks.is_empty() && services.is_empty() {
        return Vec::new();
    }
    let Ok(look) = look(loaded) else {
        return Vec::new();
    };
    let env = environment();
    let mut told = Vec::new();
    for (name, block) in blocks {
        let folder = loaded.root.join(&block.root);
        let commands = block.run.iter();
        let commands = commands.map(|words| (folder.clone(), words.clone()));
        let behind = Behind::look(&look, commands, &env, false);
        told.extend(behind.told(&format!("the recipe `{name}`")));
    }
    for (name, _) in services {
        told.extend(of_service(loaded, &look, (name, &env)));
    }
    warnings(told)
}

/// The same for one check: its own scripts, and those of the services that it uses.
pub fn hidden_by(loaded: &Loaded, name: &str) -> Vec<Diagnostic> {
    let run = loaded.config.runs.get(name);
    let run = run.filter(|_| !crate::verdict_cache::always_runs(loaded, name));
    let Some((run, look)) = run.zip(look(loaded).ok()) else {
        return Vec::new();
    };
    let env = environment();
    let own = commands(loaded, run, &env);
    let own = own.map(|(commands, env)| Behind::look(&look, commands, &env, false).computed);
    let mut told: Vec<String> = own.iter().flatten().map(hidden).collect();
    let silent = |name: &String| {
        let service = loaded.project.resource.get(name);
        service.is_some_and(|at| !at.value.says_reads())
    };
    let services = with_depended(loaded, &run.resources).into_iter();
    for name in services.filter(silent) {
        told.extend(of_service(loaded, &look, (&name, &env)));
    }
    warnings(told)
}

fn of_service(
    loaded: &Loaded,
    look: &Look,
    (name, env): (&str, &BTreeMap<String, String>),
) -> Vec<String> {
    let behind = Behind::look(look, of_resource(loaded, name), env, false);
    behind.told(&format!("the service `{}`", loaded.shown(name)))
}

fn warnings(told: Vec<String>) -> Vec<Diagnostic> {
    let told = told.into_iter();
    told.map(|why| Diagnostic::warning(&COMPUTED_PROGRAM, why))
        .collect()
}
