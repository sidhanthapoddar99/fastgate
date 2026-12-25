//! Which targets wait for a block that must run: those that name it, those whose keys count a file
//! that it writes, and those that would keep no pass beside it.

use super::Moment;
use super::files::{covers, is_glob};
use crate::verdict_cache::{counts_every_file, with_depended};
use fastgate_workspace::boundary::{Scope, Tracking, default_ignored};
use fastgate_workspace::config::{Block, Loaded};
use fastgate_workspace::select::Pattern;
use fastgate_workspace::select::chosen::taken;
use std::collections::{BTreeMap, BTreeSet};
use std::iter::successors;

/// The blocks of `due` that must end before each of `targets` starts, as `moment` saw the checkout.
/// A target that waits for none of them is not in the answer.
pub fn awaited<'t>(
    loaded: &Loaded,
    (due, moment): (&BTreeMap<String, String>, &Moment),
    targets: impl IntoIterator<Item = &'t str>,
) -> BTreeMap<String, BTreeSet<String>> {
    let recipes = &loaded.config.recipes;
    let blocks = due.keys();
    let written = blocks.map(|name| (name, Written::of(loaded, &recipes.blocks[name])));
    let written: Vec<_> = written.collect();
    let waits = |target: &'t str| {
        let named = recipes.needed([target]);
        let reader = Reader::of(loaded, moment, target);
        let blocks = written.iter();
        let blocks = blocks
            .filter(|(name, written)| named.contains(name.as_str()) || reader.counts(written));
        let blocks: BTreeSet<_> = blocks.map(|(name, _)| (*name).clone()).collect();
        (!blocks.is_empty()).then(|| (target.to_owned(), blocks))
    };
    targets.into_iter().filter_map(waits).collect()
}

/// What a block says that it writes.
struct Written {
    files: Vec<Example>,
    /// The folders that get a new name when it runs, because what it writes is not there yet.
    grows: BTreeSet<String>,
}

/// A file that one glob names.
struct Example {
    path: String,
    /// The folders before the first wildcard of the glob, or the whole of one without any.
    base: String,
    /// Whether no key counts it unless the config names it, such as a file in a build folder.
    left_out: bool,
}

impl Written {
    fn of(loaded: &Loaded, block: &Block) -> Self {
        let example = |glob: &String, path: String| Example {
            left_out: default_ignored(&path)
                || loaded.project.fastignore.skips(path.as_ref(), false),
            base: base(glob),
            path,
        };
        let globs = spelled(taken(&block.writes));
        let files = globs.iter();
        let files = files.flat_map(|glob| examples(glob).into_iter().map(|at| example(glob, at)));
        let there = |path: &&str| loaded.root.join(path).exists();
        let grows = |glob: &String| {
            let base = base(glob);
            let above = successors(Some(base.as_str()), |path| folder(path));
            let found = above.enumerate().find(|(_, path)| there(path));
            let grown = found.filter(|(at, _)| *at > 0);
            grown.map(|(_, path)| path.to_owned())
        };
        Self {
            files: files.collect(),
            grows: globs.iter().filter_map(grows).collect(),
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
    /// Its paths, or `None` when every file counts or nobody knows what it opens.
    scope: Option<Scope>,
}

impl Reader {
    fn of(loaded: &Loaded, moment: &Moment, target: &str) -> Self {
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
        let table = table.map(|table| &table.value);
        // Without a look no target has a pass to lose.
        let look = moment.look(loaded);
        let every = look.is_ok_and(|look| counts_every_file(loaded, look, target));
        let known = table.filter(|at| at.boundary.is_some() && at.says_reads != Some(false));
        let known = known.filter(|_| !every);
        let project = (&loaded.project, &loaded.compiled);
        let globs = spelled(named.chain(&services));
        let holds = |glob: &String| match is_glob(glob) {
            true => base(glob),
            false => folder(glob).unwrap_or_default().to_owned(),
        };
        Self {
            named: globs.iter().map(|glob| base(glob)).collect(),
            folders: globs.iter().map(holds).collect(),
            scope: known.and_then(|_| Scope::counted(project, target, &[]).ok()),
        }
    }

    /// Whether the block writes a file that the target may read. Two globs that differ only after
    /// their first wildcard count as meeting: then somebody waits who need not.
    fn counts(&self, written: &Written) -> bool {
        let Some(scope) = &self.scope else {
            return true;
        };
        let meets = |named: &str, made: &str| within(named, made) || within(made, named);
        let counts = |file: &Example| {
            self.named.iter().any(|named| meets(named, &file.base))
                || scope.matches(&file.path, Tracking::Untracked)
                || !file.left_out && scope.names_below(&file.base)
        };
        written.files.iter().any(counts) || written.grows.iter().any(|folder| self.watches(folder))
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
