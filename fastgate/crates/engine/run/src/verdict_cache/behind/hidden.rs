//! What the user hears of a script that builds a name only when it runs, so that every file counts.

use super::super::always_runs;
use super::{
    Behind, Command, Look, command, hidden, look, of_resource, says_reads, unread, with_depended,
};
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
        let behind = Behind::look(&look, of_resource(loaded, name), &env, false);
        told.extend(behind.told(&service(loaded, name)));
    }
    warnings(told)
}

/// A note for each `custom` whose scripts hide what they start although it has `reads`. Its pass
/// counts what `reads` says, and nobody can tell whether the hidden script is among it.
pub fn trusted_reads(loaded: &Loaded) -> Vec<String> {
    let runs = loaded.config.runs.iter();
    let mut runs = runs
        .filter(|(name, _)| says_reads(loaded, name) && !always_runs(loaded, name))
        .peekable();
    let Some(look) = runs.peek().and_then(|_| look(loaded).ok()) else {
        return Vec::new();
    };
    let env = environment();
    let told = runs.filter_map(|(name, run)| {
        let (command, env) = command(loaded, run, &env)?;
        let site = first(&look, vec![command], &env)?;
        Some(format!(
            "`{site}` starts a program by a name made while it runs, and fastgate cannot tell \
             whether `reads` of `{name}` holds it. `fastgate check --reads {name}` names the files \
             that it opens. Add those to `reads`, or write the name as it is"
        ))
    });
    told.collect()
}

/// Why each edit brings one check back: its own scripts hide what they start, or those of the
/// services that it uses do. Each says only the first place on the way from its command, because a
/// large script can lead to dozens.
pub fn hidden_by(loaded: &Loaded, name: &str) -> Vec<Diagnostic> {
    let target = loaded.project.target.get(name);
    let says = target.and_then(|target| target.value.says_reads);
    let run = loaded.config.runs.get(name);
    let run = run.filter(|_| says == Some(false) || !always_runs(loaded, name));
    let Some((run, look)) = run.zip(look(loaded).ok()) else {
        return Vec::new();
    };
    let env = environment();
    let own = command(loaded, run, &env).filter(|_| says != Some(true));
    let own = own.and_then(|(command, env)| first(&look, vec![command], &env));
    let own = own.map(|site| match says {
        Some(false) => unsaid(&site, name),
        _ => hidden(&site),
    });
    let silent = |name: &String| {
        let service = loaded.project.resource.get(name);
        service.is_some_and(|at| !at.value.says_reads())
    };
    let services = with_depended(loaded, &run.resources).into_iter();
    let services = services.filter(silent).filter_map(|name| {
        let site = first(&look, of_resource(loaded, &name), &env)?;
        Some(format!("{}.", unread(&service(loaded, &name), &site)))
    });
    let more = "It is the first such place on the way from the command, and there can be more.";
    let told = own.into_iter().chain(services);
    warnings(told.map(|why| format!("{why} {more}")))
}

/// The first place on the way from `commands` with a name that nobody can follow.
fn first(look: &Look, commands: Vec<Command>, env: &BTreeMap<String, String>) -> Option<String> {
    let mut reach = look.follow_to_doubt(commands, env);
    reach.computed.pop_first()
}

/// What a `custom` without `reads` hears of the place that hides a name.
fn unsaid(site: &str, name: &str) -> String {
    format!(
        "{site} computes a program name, and `{name}` has no `reads`, so nobody knows what it opens \
         and it runs every time. Say in `reads` what it opens outside its boundary, or `[]` for \
         nothing."
    )
}

fn service(loaded: &Loaded, name: &str) -> String {
    format!("the service `{}`", loaded.shown(name))
}

fn warnings(told: impl IntoIterator<Item = String>) -> Vec<Diagnostic> {
    let told = told.into_iter();
    told.map(|why| Diagnostic::warning(&COMPUTED_PROGRAM, why))
        .collect()
}
