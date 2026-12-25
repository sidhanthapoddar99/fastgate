//! The targets that count a changed file though no rule, read or step of the config leads from it
//! to them: a file behind a link that Git tracks, and a file that every key holds. A change of one
//! moves their keys, so it selects them too.

use super::{Owned, Scopes, config_named, deciding, whole::unread};
use crate::Unkeyable;
use fastgate_base::config_files::OLD_MAIN;
use fastgate_workspace::boundary::Tracking;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::Unseen;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

/// A listed link that leads to a changed path.
struct Leading<'a> {
    link: PathBuf,
    folder: bool,
    changed: &'a str,
}

/// Whether every target counts the file at `path`, from the project's folder, so that a change of it
/// selects them all, whichever boundary has it.
pub fn of_every_target(path: &str) -> bool {
    super::listing::everywhere(Path::new(""), Path::new(path))
}

/// Each target that counts one of the paths `changed` in such a way, with the first such path and
/// how it counts. `links` are the listed links that are no change, and every path is relative to
/// the checkout's top. A path in `untracked` is one that Git would add. `whole` says whether the
/// pass of a target counts each listed file in its reach, whatever its boundary leaves out.
pub fn unowned<'a>(
    loaded: &Loaded,
    repo: &Repo,
    links: &[String],
    changed: &'a [String],
    untracked: impl Fn(&str) -> bool,
    whole: impl Fn(&str) -> bool,
) -> BTreeMap<String, (&'a str, Unseen)> {
    let prefix = Path::new(&repo.prefix);
    let exclude = loaded.project.fastignore.prefixed(prefix);
    let config = (&loaded.compiled, &exclude);
    // The config answers for itself.
    let itself = prefix.join(OLD_MAIN);
    let rules = |name: &str| {
        let tracking = Tracking::of(untracked(name));
        deciding((&loaded.compiled, prefix), Path::new(name), tracking)
    };
    let everywhere = changed.iter().find(|name| {
        let path = Path::new(name);
        super::listing::everywhere(prefix, path)
            && path != itself
            && !unread(config, path, &rules(name))
    });
    let leading = leading(&repo.top, links, changed);
    let mut found = BTreeMap::new();
    if everywhere.is_none() && leading.is_empty() {
        return found;
    }
    for name in loaded.config.model.targets.keys() {
        // What a check tool opens is known, and its own settings select it.
        let everywhere = everywhere.filter(|_| !loaded.config.checks.contains_key(name));
        let counted = everywhere.map(|path| (path.as_str(), Unseen::Everywhere));
        let counted = counted.or_else(|| {
            let scopes =
                (!leading.is_empty()).then(|| scopes(loaded, prefix, (name, whole(name))))?;
            let mut leading = leading.iter();
            // A target whose scope cannot be told may count any link.
            let first = leading.find(|by| {
                scopes
                    .as_ref()
                    .map_or(true, |scopes| scopes.follows(&by.link, by.folder))
            });
            first.map(|by| (by.changed, Unseen::Linked))
        });
        if let Some(counted) = counted {
            found.insert(name.clone(), counted);
        }
    }
    found
}

fn scopes(
    loaded: &Loaded,
    prefix: &Path,
    (target, whole): (&str, bool),
) -> Result<Scopes, Unkeyable> {
    let targets = BTreeSet::from([target]);
    let owned = Owned::new((&loaded.project, &loaded.compiled), prefix, &targets)?;
    let reads = config_named(&loaded.compiled, &targets);
    Scopes::new((targets, whole), &loaded.project, &reads, owned)
}

/// Each of `links` that leads to one of the paths `changed`, itself or through others, with the
/// first path that it leads to. A link leads to what it names and to all below that.
fn leading<'a>(top: &Path, links: &[String], changed: &'a [String]) -> Vec<Leading<'a>> {
    let mut found = Vec::new();
    if links.is_empty() || changed.is_empty() {
        return found;
    }
    let mut ends = BTreeMap::<PathBuf, Vec<&str>>::new();
    for link in links {
        if let Some(end) = end(top, Path::new(link)) {
            ends.entry(end).or_default().push(link);
        }
    }
    let mut seen = BTreeSet::new();
    for changed in changed {
        let mut next = vec![PathBuf::from(changed)];
        while let Some(path) = next.pop() {
            for (depth, end) in path.ancestors().enumerate() {
                for link in ends.get(end).into_iter().flatten() {
                    if seen.insert(*link) {
                        let link = PathBuf::from(link);
                        next.push(link.clone());
                        found.push(Leading {
                            folder: depth > 0 || top.join(end).is_dir(),
                            link,
                            changed,
                        });
                    }
                }
            }
        }
    }
    found
}

/// Where the link at `link` leads in the checkout, relative to its `top`. What it leads to may be
/// gone, because its removal is a change too.
fn end(top: &Path, link: &Path) -> Option<PathBuf> {
    let mut at = top.join(link);
    // As many as a system follows before it calls the links a loop.
    for _ in 0..40 {
        if let Ok(real) = fastgate_base::path::canonical(&at) {
            return Some(real.strip_prefix(top).ok()?.to_owned());
        }
        let (folder, gone, rest) = missing(&at)?;
        at = match std::fs::read_link(folder.join(&gone)) {
            Ok(text) => folder.join(text).join(rest),
            Err(_) => {
                let own = folder.strip_prefix(top).ok()?;
                return Some(own.join(gone).join(rest));
            }
        };
    }
    None
}

/// The real folder where `path` first names nothing or a link to nothing, that name, and the rest
/// of the path.
fn missing(path: &Path) -> Option<(PathBuf, PathBuf, PathBuf)> {
    let mut folder = PathBuf::new();
    let mut parts = path.components();
    while let Some(part) = parts.next() {
        let next = match part {
            Component::ParentDir => folder.parent()?.to_owned(),
            part => folder.join(part),
        };
        match fastgate_base::path::canonical(&next) {
            Ok(real) => folder = real,
            Err(_) => return Some((folder, part.as_os_str().into(), parts.as_path().into())),
        }
    }
    None
}
