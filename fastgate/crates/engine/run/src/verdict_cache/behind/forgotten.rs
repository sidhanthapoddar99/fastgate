//! A `custom` whose command, or a script that it leads to, names a file that a recipe makes, and that
//! does not name the recipe. Nothing makes that file again before the check, so it can judge an old
//! one. What a test tool opens is watched. What a command names is known before it starts.
//!
//! A refusal must be right. So a folder counts only in the command itself, because a script often
//! holds the names of folders for others, and a variable counts for nothing, because it can be one of
//! the whole boundary. A name in a script that looks like a folder's counts once a file has it: before
//! that there is no old one.

use super::super::{Run, named, words::each};
use super::{Command, FOLLOWERS, Look, commands, look_names, own_words};
use crate::resource_command::environment;
use fastgate_base::parallel::ordered;
use fastgate_base::path::slashes;
use fastgate_base::threads::own_or_one;
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::{config::BAD_VALUE, run::CANNOT_START};
use fastgate_workspace::config::{Loaded, RunKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// An error for each `custom` that forgets a recipe.
pub fn check_recipes(loaded: &Loaded) -> Vec<Diagnostic> {
    let Ok(look) = look_names(loaded) else {
        return Vec::new();
    };
    check_recipes_in(loaded, &look)
}

/// As [`check_recipes`], reusing a shared checkout look and following unique commands in parallel.
pub fn check_recipes_in(loaded: &Loaded, look: &Look) -> Vec<Diagnostic> {
    let env = environment();
    let mut items: Vec<(&str, usize)> = Vec::new();
    let mut unique: Vec<(Vec<Command>, BTreeMap<String, String>)> = Vec::new();
    let mut index: BTreeMap<(Vec<Command>, BTreeMap<String, String>), usize> = BTreeMap::new();
    for name in loaded.config.runs.keys().filter(|n| can_forget(loaded, n)) {
        let Some(key) = commands(loaded, &loaded.config.runs[name], &env) else {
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
    let summaries = follow_all(look, &unique);
    items
        .into_iter()
        .filter_map(|(name, slot)| forgotten(loaded, name, &summaries[slot].0))
        .map(|why| Diagnostic::error(&BAD_VALUE, why))
        .collect()
}

fn follow_all(
    look: &Look,
    unique: &[(Vec<Command>, BTreeMap<String, String>)],
) -> Vec<super::look::FollowSummary> {
    if unique.len() <= 1 {
        return unique
            .iter()
            .map(|(cmds, env)| look.follow_cached(cmds, env))
            .collect();
    }
    let threads = own_or_one().min(FOLLOWERS).min(unique.len());
    let followed = ordered(unique, threads, |(cmds, env)| look.follow_cached(cmds, env));
    followed
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect()
}

impl Run<'_> {
    /// Why `target` must not start, although nothing that it waits for failed.
    pub(crate) fn forgotten(&self, target: &str) -> Option<Diagnostic> {
        if self.read.contains(target) || !can_forget(self.loaded, target) {
            return None;
        }
        // The files of this run can be only those that its own targets count.
        let look = look_names(self.loaded).ok()?;
        let why = looked(self.loaded, &look, target, &environment())?;
        Some(Diagnostic::error(&CANNOT_START, why))
    }
}

/// The recipe that `target` forgets, when one of `words`, which its commands and their scripts hold,
/// names a file of it.
pub(in crate::verdict_cache) fn forgotten(
    loaded: &Loaded,
    target: &str,
    words: &BTreeSet<String>,
) -> Option<String> {
    if !can_forget(loaded, target) {
        return None;
    }
    let run = &loaded.config.runs[target];
    let others = loaded.config.recipes.made_by_others(target);
    let (root, folder) = (&loaded.root, run.cwd.as_ref().unwrap_or(&loaded.root));
    let paths = |word: &str| {
        // A script may go to the main folder first.
        let mut all = named::paths(root, folder, word);
        if folder != root {
            all.extend(named::paths(root, root, word));
        }
        all.into_iter()
            .filter_map(|path| slashes(&path))
            .collect::<Vec<_>>()
    };
    let file = |path: &String| {
        let recipe = others.maker(path)?;
        let is_file = Path::new(path).extension().is_some() || others.names(path);
        (is_file || root.join(path).is_file()).then_some(recipe)
    };
    let any = |path: &String| others.maker(path).or_else(|| others.filler(path));
    let own = own_words(run);
    let own = pathlike(own.iter()).flat_map(paths);
    let own = own.filter_map(|path| Some((any(&path)?, path)));
    let led = pathlike(words.iter()).flat_map(paths);
    let led = led.filter_map(|path| Some((file(&path)?, path)));
    let (recipe, path) = own.chain(led).next()?;
    Some(format!(
        "`{target}` names `{path}`, which the recipe `{recipe}` makes. Add `recipes: [{recipe}]` to \
         it, so that it never gets an old one"
    ))
}

/// The words that can be paths. A plain one can be anything, such as the name of a script in
/// `npm run types`.
fn pathlike<'w>(words: impl Iterator<Item = &'w String>) -> impl Iterator<Item = &'w str> {
    let words = words.flat_map(|text| each(text));
    words.filter(|word| word.contains(['/', '.']))
}

fn looked(
    loaded: &Loaded,
    look: &Look,
    target: &str,
    env: &BTreeMap<String, String>,
) -> Option<String> {
    let (commands, env) = commands(loaded, &loaded.config.runs[target], env)?;
    forgotten(loaded, target, &look.follow(commands, &env).words)
}

/// Whether `target` runs a command of the project's own, and the project has a recipe that it does not
/// wait for.
fn can_forget(loaded: &Loaded, target: &str) -> bool {
    let recipes = &loaded.config.recipes;
    let run = loaded.config.runs.get(target);
    run.is_some_and(|run| matches!(run.kind, RunKind::Command { .. } | RunKind::PerFile(_)))
        && recipes.needed([target]).len() < recipes.blocks.len()
}
