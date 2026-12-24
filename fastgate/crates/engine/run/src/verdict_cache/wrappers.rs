//! The programs that mise starts in place of a command, by a `[wrappers]` table of one of its config
//! files. Such a file can lie above the checkout or in the user's settings, where nothing else counts
//! it. So where a wrapper may stand before a command of a target, mise is asked for its config files,
//! and each of them counts. What the wrapper's own program does is not followed, and each run says so.

use super::Unkeyable;
use super::apart::{Apart, Before};
use super::snapshot::Reader;
use crate::language::ToolQuery;
use fastgate_cache::declared::{RunInputs, may_be_wrapped, wrapped_in};
use fastgate_cache::input::{InputKind, declared_input};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Where programs of a target start: the folder, and the environment that counts and the whole one.
pub(super) type Place<'a> = (
    &'a Path,
    &'a [(OsString, OsString)],
    &'a BTreeMap<String, String>,
);

/// Where the programs of a target start, as `own`, those of its steps that start `apart` in the
/// project's folder, and those before a `wrap`.
pub(super) fn places<'a>(
    own: Place<'a>,
    (root, apart): (&'a Path, &'a [Apart]),
    before: &'a [Before<'_>],
) -> Vec<Place<'a>> {
    let apart = (apart.iter()).map(|it| (root, &it.effective[..], &*it.env));
    let before = (before.iter()).map(|it| (it.asked, &it.launch.effective[..], &it.launch.env));
    std::iter::once(own).chain(apart).chain(before).collect()
}

/// How many commands, and how many files, a message names.
const NAMED: usize = 5;

impl Reader<'_> {
    /// Adds to `inputs` the config files that mise reads in each of `places`, when one of them wraps a
    /// command that `inputs` found. Gives what a run tells of them.
    pub(super) fn wrappers(
        &self,
        inputs: &mut RunInputs,
        places: &[Place<'_>],
    ) -> Result<Option<String>, Unkeyable> {
        let mut found: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
        for path in inputs.stamps().iter().map(|stamp| stamp.key().0) {
            if let Some(mise) = may_be_wrapped(path) {
                let name = path.file_name().map(|name| name.to_string_lossy().into());
                found.entry(mise).or_default().extend(name);
            }
        }
        let (mut wrapped, mut by) = (BTreeSet::new(), BTreeSet::new());
        for (mise, names) in &found {
            let query =
                |cwd| ToolQuery::new(mise.to_string_lossy(), ["config", "ls", "--json"], cwd);
            for &(cwd, effective, env) in places {
                let files = self.answers.ask(&query(cwd), effective, env);
                let files = config_files(&files.map_err(Unkeyable::new)?)?;
                let before = by.len();
                for (path, text) in &files {
                    let all = wrapped_in(text);
                    if all.iter().any(|name| names.contains(name)) {
                        wrapped.extend(all);
                        by.insert(path.clone());
                    }
                }
                if by.len() > before {
                    self.count_files(inputs, files.into_keys())?;
                }
            }
        }
        Ok((!by.is_empty()).then(|| tells(&wrapped, &by)))
    }

    fn count_files(
        &self,
        inputs: &mut RunInputs,
        files: impl Iterator<Item = PathBuf>,
    ) -> Result<(), Unkeyable> {
        let root = &self.loaded.root;
        let mut stamps = Vec::new();
        for path in files.filter(|path| !inputs.lists(path)) {
            let stamp = declared_input(root, path, InputKind::NativeContent);
            let stamp = stamp.map_err(|_| unread())?;
            stamps.push(stamp.relative_to(root));
        }
        inputs.include(stamps);
        Ok(())
    }
}

/// The config files that `mise config ls --json` lists in `answer`, each with its text.
fn config_files(answer: &str) -> Result<BTreeMap<PathBuf, String>, Unkeyable> {
    #[derive(serde::Deserialize)]
    struct Listed {
        path: PathBuf,
    }
    let listed: Vec<Listed> = serde_json::from_str(answer).map_err(|_| unread())?;
    let read = |Listed { path }| {
        let resolved = fastgate_base::path::resolve_guarded(&path);
        let text = resolved.and_then(|file| std::fs::read_to_string(file).ok());
        Ok((path, text.ok_or_else(unread)?))
    };
    listed.into_iter().map(read).collect()
}

fn unread() -> Unkeyable {
    Unkeyable::new("the config files of mise, which wrap a command, could not be read".into())
}

/// What a run tells of the wrappers of the commands `names` in the config files `by`.
fn tells(names: &BTreeSet<String>, by: &BTreeSet<PathBuf>) -> String {
    let named = |all: &mut dyn Iterator<Item = String>, len: usize| {
        let mut said: Vec<_> = all.take(NAMED).map(|name| format!("`{name}`")).collect();
        said.extend((len > NAMED).then(|| format!("{} more", len - NAMED)));
        said.join(", ")
    };
    format!(
        "mise starts {} through a wrapper, by the `[wrappers]` in {}. A pass counts these settings, \
         but not what the wrapper's own program does or reads. After a change there, run once with \
         `--no-cache`.",
        named(&mut names.iter().cloned(), names.len()),
        named(
            &mut by.iter().map(|path| path.display().to_string()),
            by.len()
        ),
    )
}

impl super::Run<'_> {
    /// Tells once in this run of the wrappers in `wrapped`. A `target` that always runs reuses no pass,
    /// so nothing can go unseen.
    pub(super) fn warn_wrapped(&mut self, target: &str, wrapped: Option<&String>) {
        if let Some(cause) = wrapped.filter(|_| !self.always_runs(target)) {
            self.warn_once(&fastgate_diag::codes::select::WRAPPER_UNSEEN, cause);
        }
    }
}
