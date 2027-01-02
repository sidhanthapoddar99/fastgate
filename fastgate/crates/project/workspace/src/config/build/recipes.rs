//! The blocks of the recipes, resolved: what each one runs, reads and makes, and what it waits for.

mod block;
mod faults;
mod folder;
mod forgotten;
mod made;
mod makes;
#[cfg(test)]
mod tests;

use super::paths::{Paths, ROOT_WORD};
use super::resolve::location;
use super::runs::timeout_of;
use super::values::command_fault;
use crate::config::de::Sourced;
use crate::config::keys::project::ProjectFile;
use crate::config::keys::recipe::BlockDef;
use crate::select::Pattern;
use crate::select::matcher::PatternSet;
pub use block::{Block, Filled, follows_scripts};
use fastgate_diag::{Diagnostic, codes};
pub(super) use forgotten::forgotten;
pub(super) use made::made_from;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

/// Every block by its full name, and which of them each target reads the files of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recipes {
    pub blocks: BTreeMap<String, Block>,
    used: BTreeMap<String, Vec<String>>,
}

impl Recipes {
    /// The blocks that `target` itself names.
    pub fn of(&self, target: &str) -> &[String] {
        self.used.get(target).map_or(&[], Vec::as_slice)
    }

    /// Every block that must have ended well before `targets` run, those behind others included.
    pub fn needed<'t>(&self, targets: impl IntoIterator<Item = &'t str>) -> BTreeSet<&str> {
        let named = targets.into_iter().flat_map(|target| self.of(target));
        self.closure(named.map(String::as_str))
    }

    /// `names` and every block that they wait for.
    pub fn closure<'a>(&'a self, names: impl IntoIterator<Item = &'a str>) -> BTreeSet<&'a str> {
        let mut found = BTreeSet::new();
        let mut next: Vec<&str> = names.into_iter().collect();
        while let Some(name) = next.pop() {
            if let Some((name, block)) = self.blocks.get_key_value(name)
                && found.insert(name.as_str())
            {
                next.extend(block.after.iter().map(String::as_str));
            }
        }
        found
    }

    /// `names` with every block behind what it waits for.
    pub fn in_order<'a>(&'a self, names: &BTreeSet<&'a str>) -> Vec<&'a str> {
        let mut order: Vec<&str> = Vec::new();
        while order.len() < names.len() {
            let waits = |name: &str| {
                let mut after = self.blocks[name].after.iter().map(String::as_str);
                after.any(|name| names.contains(name) && !order.contains(&name))
            };
            let next = names
                .iter()
                .filter(|name| !order.contains(*name) && !waits(name));
            let next: Vec<&str> = next.copied().collect();
            // The config refuses a circle, so each round finds one.
            if next.is_empty() {
                break;
            }
            order.extend(next);
        }
        order
    }
}

/// Resolves every block, or says what stands wrong in them.
pub(super) fn recipes_of(
    file: &ProjectFile,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Recipes {
    let mut blocks = BTreeMap::new();
    for (name, def) in &file.recipe {
        faults::name(name, def, faults);
        let before = faults.len();
        let block = block_of(name, def, paths, faults);
        if faults.len() == before {
            blocks.insert(name.clone(), block);
        }
    }
    faults::waits(file, faults);
    faults::circle(file, faults);
    faults::written_twice(file, &blocks, faults);
    folder::validate(file, &blocks, paths, faults);
    faults::service_overlap(file, &blocks, faults);
    let recipes = Recipes {
        blocks,
        used: used(file),
    };
    faults::sources(file, &recipes, faults);
    recipes
}

/// A warning for each block that does not say what it makes.
pub(in crate::config) fn unnamed(file: &ProjectFile) -> Vec<Diagnostic> {
    let silent = file.recipe.iter().filter(|(_, def)| {
        def.value
            .writes
            .iter()
            .all(|line| line.value.starts_with('!'))
    });
    let warning = |(name, def): (&String, &Sourced<BlockDef>)| {
        let why = format!(
            "the recipe `{name}` has no `writes`, so it and each check behind it run every time"
        );
        let warning = Diagnostic::warning(&codes::run::MAKES_NOTHING, why);
        let warning = warning.about(format!("recipe {name}"));
        def.source.place(warning, &def.key)
    };
    silent.map(warning).collect()
}

/// The blocks each target names. A target that runs others hands its blocks to them.
fn used(file: &ProjectFile) -> BTreeMap<String, Vec<String>> {
    let mut used: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, target) in &file.target {
        let named: Vec<String> = target
            .value
            .recipes
            .iter()
            .map(|at| at.value.clone())
            .collect();
        if named.is_empty() {
            continue;
        }
        let parts = target.value.parts.iter().flat_map(|parts| &parts.value);
        for part in parts.map(|part| &part.value) {
            used.entry(part.clone()).or_default().extend(named.clone());
        }
        used.entry(name.clone()).or_default().extend(named);
    }
    for names in used.values_mut() {
        names.sort_unstable();
        names.dedup();
    }
    used
}

fn block_of(
    name: &str,
    def: &Sourced<BlockDef>,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Block {
    let at = &def.value;
    faults.extend(at.run.iter().chain(&at.cleanup).filter_map(command_fault));
    super::resolve::check_lease_env(&at.env, faults);
    let words = |list: &[Sourced<Vec<String>>]| list.iter().map(|one| one.value.clone()).collect();
    let own = |one: &Sourced<String>| one.value.clone();
    let texts = |map: &BTreeMap<String, Sourced<String>>| {
        let texts = map.iter().map(|(name, text)| (name.clone(), own(text)));
        texts.collect::<BTreeMap<_, _>>()
    };
    let block = Block {
        run: words(&at.run),
        cleanup: words(&at.cleanup),
        root: root_of(at.root.as_ref(), paths, faults),
        has_reads: at.reads.is_some(),
        reads: patterns(
            at.reads.as_deref().unwrap_or_default(),
            &format!("the `reads` of {name}"),
            faults,
        ),
        writes: patterns(&at.writes, &format!("the `writes` of {name}"), faults),
        packages: at.packages.iter().map(own).collect(),
        language: at.language.as_ref().map(|language| language.value),
        platform: at.platform.as_ref().map(|platform| platform.value.clone()),
        after: at.depends_on.iter().map(own).collect(),
        args: texts(&at.args),
        env: texts(&at.env),
        ram_folder: at.ram_folder.as_ref().map(own),
        limit: timeout_of(at.limit.as_ref(), faults),
        request: at
            .request
            .iter()
            .map(|(name, kind)| (name.clone(), kind.value))
            .collect(),
        wrap: at
            .wrap
            .as_ref()
            .map_or_else(Vec::new, |wrap| wrap.value.clone()),
        reuse: at.reuse.as_ref().is_none_or(|reuse| reuse.value),
        source: location(def, faults),
    };
    faults::shape(def, &block, faults);
    block
}

/// The folder that a block's commands start in, relative to the project.
fn root_of(
    root: Option<&Sourced<String>>,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> String {
    let Some(root) = root else {
        return String::new();
    };
    let folder = plain(&root.value).and_then(|folder| {
        paths.literal(root)?;
        Ok(folder)
    });
    folder.unwrap_or_else(|why| {
        faults.push(root.diagnostic(&codes::config::BAD_VALUE, why));
        String::new()
    })
}

/// Globs from the project's main folder, in the one spelling that a path from Git has.
fn patterns(globs: &[Sourced<String>], what: &str, faults: &mut Vec<Diagnostic>) -> Vec<Pattern> {
    let mut found = Vec::new();
    for glob in globs {
        let (sign, own) = match glob.value.strip_prefix('!') {
            Some(own) => ("!", own),
            None => ("", glob.value.as_str()),
        };
        match plain(own) {
            Ok(text) if !text.is_empty() => found.push(Pattern {
                glob: format!("{sign}{text}"),
                source: location(glob, faults),
            }),
            Ok(_) => faults.push(glob.diagnostic(
                &codes::config::BAD_VALUE,
                "name a file, a folder or a glob below the project's main folder",
            )),
            Err(why) => faults.push(glob.diagnostic(&codes::config::BAD_VALUE, why)),
        }
    }
    PatternSet::new(&found, what, faults);
    found
}

/// `text` as a path from the project's main folder, without `.` and with `..` worked out.
fn plain(text: &str) -> Result<String, String> {
    let outside =
        || format!("`{text}` leads outside the project; paths here start at its main folder");
    if text.starts_with('~') || text.contains(ROOT_WORD) || text.contains('\\') {
        return Err(outside());
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in Path::new(text).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part.to_str().expect("a part of a text")),
            Component::ParentDir if parts.pop().is_some() => {}
            _ => return Err(outside()),
        }
    }
    Ok(parts.join("/"))
}
