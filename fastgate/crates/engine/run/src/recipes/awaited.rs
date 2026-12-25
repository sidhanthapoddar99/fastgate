//! Which targets wait for a block that must run: those that name it, those whose keys count a file
//! that it writes, and those that would keep no pass beside it.

use super::files::{covers, is_glob};
use crate::verdict_cache::{always_runs, with_depended};
use fastgate_workspace::boundary::{Scope, Tracking};
use fastgate_workspace::config::{Block, Loaded};
use fastgate_workspace::select::Pattern;
use fastgate_workspace::select::chosen::taken;
use std::collections::{BTreeMap, BTreeSet};
use std::iter::successors;

/// The blocks of `due` that must end before each of `targets` starts. A target that waits for none
/// of them is not in the answer. `ignored` gives those of some paths that Git ignores.
pub fn awaited<'t>(
    loaded: &Loaded,
    due: &BTreeMap<String, String>,
    targets: impl IntoIterator<Item = &'t str>,
    ignored: impl FnOnce(&BTreeSet<String>) -> BTreeSet<String>,
) -> BTreeMap<String, BTreeSet<String>> {
    let recipes = &loaded.config.recipes;
    let mut written: BTreeMap<&str, Written> = due
        .keys()
        .map(|name| (name.as_str(), Written::of(loaded, &recipes.blocks[name])))
        .collect();
    let names = written.values().flat_map(|written| &written.examples);
    let ignored = ignored(&names.cloned().collect());
    for written in written.values_mut() {
        written.listed = !written.examples.iter().any(|path| ignored.contains(path));
    }
    let waits = |target: &'t str| {
        let named = recipes.needed([target]);
        let reader = Reader::of(loaded, target);
        let blocks = written
            .iter()
            .filter(|(name, written)| named.contains(*name) || reader.counts(written));
        let blocks: BTreeSet<_> = blocks.map(|(name, _)| (*name).to_owned()).collect();
        (!blocks.is_empty()).then(|| (target.to_owned(), blocks))
    };
    targets.into_iter().filter_map(waits).collect()
}

/// What a block says that it writes.
struct Written {
    /// The folders before the first wildcard of each glob, or the whole of one without any.
    bases: Vec<String>,
    /// A path for each glob as one of its files could have it.
    examples: Vec<String>,
    /// The folders that get a new name when it runs, because what it writes is not there yet.
    grows: BTreeSet<String>,
    /// Whether Git lists its files, so that a key can count them without naming them.
    listed: bool,
}

impl Written {
    fn of(loaded: &Loaded, block: &Block) -> Self {
        let globs = spelled(taken(&block.writes));
        let bases: Vec<_> = globs.iter().map(|glob| base(glob)).collect();
        let there = |path: &&str| loaded.root.join(path).exists();
        let grows = |base: &String| {
            let above = successors(Some(base.as_str()), |path| folder(path));
            let found = above.enumerate().find(|(_, path)| there(path));
            found
                .filter(|(at, _)| *at > 0)
                .map(|(_, path)| path.to_owned())
        };
        Self {
            grows: bases.iter().filter_map(grows).collect(),
            bases,
            examples: globs.iter().flat_map(|glob| examples(glob)).collect(),
            listed: true,
        }
    }
}

/// What the key of a target counts.
struct Reader {
    /// The [`base`] of each glob that names its files: its own `reads`, and what its services and its
    /// database are made from.
    named: Vec<String>,
    /// The folder that holds what each of those globs names.
    folders: BTreeSet<String>,
    /// Its paths, or `None` when every file that Git lists counts.
    scope: Option<Scope>,
}

impl Reader {
    fn of(loaded: &Loaded, target: &str) -> Self {
        let model = loaded.compiled.model();
        let own = model.targets.get(target);
        let database = own.and_then(|own| model.databases.get(own.database.as_ref()?));
        let served = database.map(|paths| paths.globs.iter().chain(&paths.files));
        let named = own.into_iter().flat_map(|own| own.inputs());
        let named = named.chain(served.into_iter().flatten());
        let services = with_depended(loaded, &loaded.config.runs[target].resources);
        let services = services.iter().filter_map(|name| {
            let service = loaded.project.resource.get(name)?;
            Some(service.value.input_patterns(&loaded.root))
        });
        let services: Vec<_> = services.flatten().collect();
        let table = loaded.project.target.get(target);
        let bounded = table.is_some_and(|table| table.value.boundary.is_some());
        let project = (&loaded.project, &loaded.compiled);
        let globs = spelled(named.chain(&services));
        let holds = |glob: &String| match is_glob(glob) {
            true => base(glob),
            false => folder(glob).unwrap_or_default().to_owned(),
        };
        Self {
            named: globs.iter().map(|glob| base(glob)).collect(),
            folders: globs.iter().map(holds).collect(),
            scope: (bounded && !always_runs(loaded, target))
                .then(|| Scope::counted(project, target, &[]).ok())
                .flatten(),
        }
    }

    fn counts(&self, written: &Written) -> bool {
        // Two globs that differ only after their first wildcard count as meeting: then somebody
        // waits who need not.
        let meets = |named: &String| {
            let mut made = written.bases.iter();
            made.any(|made| within(named, made) || within(made, named))
        };
        let owns = |path: &String| match &self.scope {
            Some(scope) if written.listed => scope.matches(path, Tracking::Untracked),
            Some(scope) => scope.explicitly_includes(path),
            None => written.listed,
        };
        self.named.iter().any(meets)
            || written.examples.iter().any(owns)
            || written.grows.iter().any(|folder| self.watches(folder))
    }

    /// Whether a new name in `grown` costs the target its pass. A name that comes to the folder of a
    /// file that it reads, or to one above, can mean that the test read a file that is gone again.
    /// The project's main folder counts only for a file that lies there.
    fn watches(&self, grown: &str) -> bool {
        let above = |folder: &String| folder == grown || !grown.is_empty() && covers(grown, folder);
        self.folders.iter().any(above) || self.named.iter().any(|named| within(named, grown))
    }
}

/// The globs of `lines` with each `{a,b}` in them written out.
fn spelled<'a>(lines: impl IntoIterator<Item = &'a Pattern>) -> Vec<String> {
    let lines = lines.into_iter();
    lines.flat_map(|line| choices(&line.glob)).collect()
}

fn choices(glob: &str) -> Vec<String> {
    let Some((before, rest)) = glob.split_once('{') else {
        return vec![glob.to_owned()];
    };
    let (mut depth, mut parts) = (0, vec![String::new()]);
    for (at, next) in rest.char_indices() {
        match next {
            '}' if depth == 0 => {
                let after = &rest[at + 1..];
                let whole = parts.iter().map(|part| format!("{before}{part}{after}"));
                return whole.flat_map(|glob| choices(&glob)).collect();
            }
            ',' if depth == 0 => parts.push(String::new()),
            _ => {
                depth += i32::from(next == '{') - i32::from(next == '}');
                parts.last_mut().expect("never empty").push(next);
            }
        }
    }
    vec![glob.to_owned()]
}

/// Whether `path` is `folder` or lies in it. The project's main folder has no name.
fn within(folder: &str, path: &str) -> bool {
    folder.is_empty() || covers(folder, path)
}

/// The folder that holds `path`: the project's main folder is the last one, and lies in none.
fn folder(path: &str) -> Option<&str> {
    let above = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    (!path.is_empty()).then_some(above)
}

/// The parts of a glob before the first one with a wildcard.
fn base(glob: &str) -> String {
    let plain = glob.split('/').take_while(|part| !is_glob(part));
    plain.collect::<Vec<_>>().join("/")
}

/// Paths that `glob` names. One without a wildcard can be a file or a folder.
fn examples(glob: &str) -> Vec<String> {
    let glob = glob.trim_end_matches('/');
    if !is_glob(glob) {
        return vec![glob.to_owned(), format!("{glob}/x")];
    }
    let part = |part: &str| {
        if part == "**" {
            "x".to_owned()
        } else {
            named(part)
        }
    };
    let parts: Vec<_> = glob.split('/').map(part).collect();
    vec![parts.join("/")]
}

/// A name that one part of a glob matches.
fn named(part: &str) -> String {
    let mut name = String::new();
    let mut left = part.chars();
    while let Some(next) = left.next() {
        match next {
            '*' | '?' => name.push('x'),
            '[' => name.extend(left.by_ref().take_while(|at| *at != ']').last()),
            plain => name.push(plain),
        }
    }
    name
}

#[cfg(test)]
mod tests;
