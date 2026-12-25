//! What the user hears of a script that builds a name only when it runs, so that every file counts.

use super::super::always_runs;
use super::{
    Behind, Command, FOLLOWERS, Look, commands, hidden, look_names, of_resource, says_reads,
    unread, with_depended,
};
use crate::resource_command::environment;
use fastgate_base::parallel::ordered;
use fastgate_base::threads::own_or_one;
use fastgate_diag::{Diagnostic, codes::select::COMPUTED_PROGRAM};
use fastgate_workspace::config::Loaded;
use std::collections::BTreeMap;

/// A warning for each recipe and each service without `reads` whose scripts hide what they start.
pub fn check_scripts(loaded: &Loaded) -> Vec<Diagnostic> {
    let Ok(look) = look_names(loaded) else {
        return Vec::new();
    };
    check_scripts_in(loaded, &look)
}

/// As [`check_scripts`], reusing a shared checkout look and deduplicating identical command sets.
pub fn check_scripts_in(loaded: &Loaded, look: &Look) -> Vec<Diagnostic> {
    let mut items: Vec<(String, usize)> = Vec::new();
    let mut unique: Vec<Vec<Command>> = Vec::new();
    let mut index: BTreeMap<Vec<Command>, usize> = BTreeMap::new();
    let mut push = |who: String, cmds: Vec<Command>| {
        let slot = *index.entry(cmds.clone()).or_insert_with(|| {
            let at = unique.len();
            unique.push(cmds);
            at
        });
        items.push((who, slot));
    };
    for (name, block) in loaded
        .config
        .recipes
        .blocks
        .iter()
        .filter(|(_, b)| !b.has_reads)
    {
        let folder = loaded.root.join(&block.root);
        let cmds = block
            .run
            .iter()
            .map(|words| (folder.clone(), words.clone()))
            .collect();
        push(format!("the recipe `{name}`"), cmds);
    }
    for (name, _) in loaded
        .project
        .resource
        .iter()
        .filter(|(_, at)| !at.value.says_reads())
    {
        push(service(loaded, name), of_resource(loaded, name));
    }
    if unique.is_empty() {
        return Vec::new();
    }
    let env = environment();
    let threads = own_or_one().min(FOLLOWERS).min(unique.len());
    let results: Vec<Behind> = if unique.len() <= 1 {
        unique
            .iter()
            .map(|cmds| Behind::look(look, cmds.iter().cloned(), &env, false))
            .collect()
    } else {
        ordered(&unique, threads, |cmds| {
            Behind::look(look, cmds.iter().cloned(), &env, false)
        })
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect()
    };
    let told = items
        .into_iter()
        .flat_map(|(who, slot)| results[slot].told(&who));
    warnings(told)
}

/// A note for each `custom` whose scripts hide what they start although it has `reads`. Its pass
/// counts what `reads` says, and nobody can tell whether the hidden script is among it.
pub fn trusted_reads(loaded: &Loaded) -> Vec<String> {
    let Ok(look) = look_names(loaded) else {
        return Vec::new();
    };
    trusted_reads_in(loaded, &look)
}

/// As [`trusted_reads`], reusing a shared checkout look and following unique commands in parallel.
pub fn trusted_reads_in(loaded: &Loaded, look: &Look) -> Vec<String> {
    let env = environment();
    let mut items: Vec<(&str, usize)> = Vec::new();
    let mut unique: Vec<(Vec<Command>, BTreeMap<String, String>)> = Vec::new();
    let mut index: BTreeMap<(Vec<Command>, BTreeMap<String, String>), usize> = BTreeMap::new();
    for (name, run) in loaded
        .config
        .runs
        .iter()
        .filter(|(name, _)| says_reads(loaded, name) && !always_runs(loaded, name))
    {
        let Some(key) = commands(loaded, run, &env) else {
            continue;
        };
        let slot = *index.entry(key.clone()).or_insert_with(|| {
            let at = unique.len();
            unique.push(key);
            at
        });
        items.push((name.as_str(), slot));
    }
    if unique.is_empty() {
        return Vec::new();
    }
    let sites = first_all(look, &unique);
    items
        .into_iter()
        .filter_map(|(name, slot)| {
            let site = sites[slot].as_deref()?;
            Some(format!(
                "`{site}` starts a program by a name made while it runs, and fastgate cannot tell \
                 whether `reads` of `{name}` holds it. `fastgate check --reads {name}` names the \
                 files that it opens. Add those to `reads`, or write the name as it is"
            ))
        })
        .collect()
}

fn first_all(
    look: &Look,
    unique: &[(Vec<Command>, BTreeMap<String, String>)],
) -> Vec<Option<String>> {
    if unique.len() <= 1 {
        return unique
            .iter()
            .map(|(cmds, env)| look.first_computed_cached(cmds, env))
            .collect();
    }
    let threads = own_or_one().min(FOLLOWERS).min(unique.len());
    let found = ordered(unique, threads, |(cmds, env)| {
        look.first_computed_cached(cmds, env)
    });
    found.into_iter().map(Option::flatten).collect()
}

/// Why each edit brings one check back: its own scripts hide what they start, or those of the
/// services that it uses do. Each says only the first place on the way from its command, because a
/// large script can lead to dozens.
pub fn hidden_by(loaded: &Loaded, name: &str) -> Vec<Diagnostic> {
    let says = says(loaded, name);
    if says != Some(false) && always_runs(loaded, name) {
        return Vec::new();
    }
    let Ok(look) = look_names(loaded) else {
        return Vec::new();
    };
    let more = "It is the first such place on the way from the command, and there can be more.";
    let told = sites(loaded, &look, name).map(|(of, site)| match of {
        Some(of) => format!("{}. {more}", unread(&service(loaded, &of), &site)),
        None if says == Some(false) => format!("{} {more}", unsaid(&site, name)),
        None => format!("{} {more}", hidden(&site)),
    });
    warnings(told)
}

/// Whether a new file anywhere in the checkout ends the pass of a check, also one that Git ignores.
/// One that always runs has no pass that a run would reuse.
pub(crate) fn counts_every_file(loaded: &Loaded, look: &Look, name: &str) -> bool {
    !always_runs(loaded, name) && sites(loaded, look, name).next().is_some()
}

/// The first place that hides a name on the way from the check's own commands, and from those of
/// each service without `reads` that it uses, with the service's name. What `reads` says holds.
fn sites<'a>(
    loaded: &'a Loaded,
    look: &'a Look,
    name: &str,
) -> impl Iterator<Item = (Option<String>, String)> + 'a {
    let env = environment();
    let run = loaded.config.runs.get(name);
    let own = run.filter(|_| says(loaded, name) != Some(true));
    let own = own.and_then(|run| commands(loaded, run, &env));
    let own = own.and_then(|(commands, env)| first(look, commands, &env));
    let silent = |name: &String| {
        let service = loaded.project.resource.get(name);
        service.is_some_and(|at| !at.value.says_reads())
    };
    let services = run.map(|run| with_depended(loaded, &run.resources));
    let services = services.into_iter().flatten().filter(silent);
    let services = services.filter_map(move |name| {
        let site = first(look, of_resource(loaded, &name), &env)?;
        Some((Some(name), site))
    });
    own.map(|site| (None, site)).into_iter().chain(services)
}

/// What the project says of the files that a check opens.
fn says(loaded: &Loaded, name: &str) -> Option<bool> {
    let target = loaded.project.target.get(name);
    target.and_then(|target| target.value.says_reads)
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
