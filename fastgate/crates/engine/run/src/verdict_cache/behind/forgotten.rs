//! A `custom` whose command, or a script that it leads to, names a file that a recipe makes, and that
//! does not name the recipe. Nothing makes that file again before the check, so it can judge an old
//! one. What a test tool opens is watched. What a command names is known before it starts.
//!
//! A refusal must be right. So a folder counts only in the command itself, because a script often
//! holds the names of folders for others, and a variable counts for nothing, because it can be one of
//! the whole boundary. A name in a script that looks like a folder's counts once a file has it: before
//! that there is no old one.

use super::super::{Run, named, words::each};
use super::{Look, commands, look, own_words};
use crate::resource_command::environment;
use fastgate_base::path::slashes;
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::{config::BAD_VALUE, run::CANNOT_START};
use fastgate_workspace::config::{Loaded, RunKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

/// An error for each `custom` that forgets a recipe.
pub fn check_recipes(loaded: &Loaded) -> Vec<Diagnostic> {
    let names = loaded.config.runs.keys();
    let mut names = names.filter(|name| can_forget(loaded, name)).peekable();
    let Some(look) = names.peek().and_then(|_| look(loaded).ok()) else {
        return Vec::new();
    };
    let env = environment();
    let told = names.filter_map(|name| looked(loaded, &look, name, &env));
    told.map(|why| Diagnostic::error(&BAD_VALUE, why)).collect()
}

impl Run<'_> {
    /// Why `target` must not start, although nothing that it waits for failed.
    pub(crate) fn forgotten(&self, target: &str) -> Option<Diagnostic> {
        if !can_forget(self.loaded, target) {
            return None;
        }
        let look = match &self.files {
            Some(files) => Look::of_files(self.loaded, Arc::clone(files)),
            None => look(self.loaded).ok()?,
        };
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
        let own = named::paths(root, folder, word).into_iter();
        let all = own.chain(named::paths(root, root, word));
        all.filter_map(|path| slashes(&path)).collect::<Vec<_>>()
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
