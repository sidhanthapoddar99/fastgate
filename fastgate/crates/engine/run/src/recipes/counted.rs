//! The files whose content counts for a block. Its key is made of them, and a change of one selects
//! every check behind the block, by the same rule.

use super::Blocks;
use super::code::{Code, may_be_code};
use super::files::{self, Caches};
use super::moment::{Moment, Names};
use super::record::Record;
use crate::verdict_cache::{each_word, named_paths};
use fastgate_base::path::{project_path, slashes};
use fastgate_cache::input::{InputKind, recheck_input};
use fastgate_workspace::config::{Block, Filled};
use fastgate_workspace::select::Pattern;
use fastgate_workspace::select::chosen::{Chosen, taken};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What a block says of the files that it opens: its `reads`, and what its commands name.
pub(super) struct Said {
    reads: Option<Chosen>,
    /// Files and folders.
    named: BTreeSet<String>,
}

impl Said {
    /// Whether a file that Git lists, or listed, counts.
    fn holds(&self, path: &str) -> bool {
        self.reads.as_ref().is_some_and(|reads| reads.holds(path))
            || self.named.iter().any(|named| files::covers(named, path))
    }
}

impl Blocks<'_> {
    pub(super) fn said(&self, block: &Block, filled: &Filled) -> Said {
        Said {
            reads: chosen(&block.reads),
            named: self.named_by(block, filled),
        }
    }

    /// Every file whose content counts for the block: each that it says and Git lists, those that
    /// `reads` name in full although Git ignores them, and its code.
    pub(super) fn counted(
        &self,
        (block, filled): (&Block, &Filled),
        code: &Code,
        names: &Names,
    ) -> Result<BTreeSet<PathBuf>, String> {
        let said = self.said(block, filled);
        let mut paths = self.unlisted(block, &said, names)?;
        let is_file = |name: &&String| !names.leads_to_folder(self.root, name);
        let listed = names.all.iter().filter(|name| said.holds(name));
        paths.extend(listed.filter(is_file).cloned());
        let makes = self.makes(block);
        paths.retain(|path| !makes(path));
        let paths = paths.iter().map(|path| self.root.join(path));
        Ok(paths.chain(code.files.iter().cloned()).collect())
    }

    /// The files that the block says and that are in no list of Git: those behind a link to a
    /// folder, because Git lists the link alone, those that `reads` name in full, and each script
    /// that a command names. A folder that a command names is most often where the block writes, so
    /// only `reads` make what lies there count.
    pub(super) fn unlisted(
        &self,
        block: &Block,
        said: &Said,
        names: &Names,
    ) -> Result<BTreeSet<String>, String> {
        let folders = names.folders(self.root).filter(|name| said.holds(name));
        let scripts = (said.named.iter()).filter(|name| self.root.join(name).is_file());
        let ignored = plain(block)
            .chain(scripts)
            .filter(|name| !names.has_below(name));
        let mut found = BTreeSet::new();
        for name in folders.chain(ignored) {
            found.extend(files::below(self.root, name, Caches::Pass)?);
        }
        let makes = self.makes(block);
        found.retain(|path| !makes(path));
        Ok(found)
    }

    /// The first of `changed`, paths from the project's main folder, that counts for the block, or
    /// a file that it made or that Git ignores and that changed since the block ran here.
    pub(super) fn moved_by(
        &self,
        name: &str,
        (changed, untracked): (&[String], &BTreeSet<String>),
        moment: &Moment,
    ) -> Option<String> {
        let block = self.block(name);
        let record = self.record(name, moment);
        let makes = self.makes(block);
        let good = record.as_deref().filter(|record| record.failed.is_none());
        let wrote = |path: &&String| makes(path) && (good.is_none() || !untracked.contains(*path));
        if let Some(path) = changed.iter().find(wrote) {
            return Some(path.clone());
        }
        let inputs: Vec<&String> = changed.iter().filter(|path| !makes(path)).collect();
        if let Some(first) = inputs.first() {
            let moved = match block.reads_unknown() {
                Some(_) => Some((*first).clone()),
                // Without an answer of its tools nobody knows its inputs.
                None => (self.first_of(block, &inputs, record.as_deref(), moment))
                    .unwrap_or_else(|_| Some((*first).clone())),
            };
            if moved.is_some() {
                return moved;
            }
        }
        let record = record.as_deref()?;
        if let Some(path) = good.and_then(|good| self.made_moved(name, block, good, moment)) {
            return Some(path);
        }
        self.ignored_moved(block, record, moment)
    }

    /// A file that the block makes and that is gone, added, or changed since its last good end.
    fn made_moved(
        &self,
        name: &str,
        block: &Block,
        record: &Record,
        moment: &Moment,
    ) -> Option<String> {
        if block.makes_unknown() {
            return None;
        }
        match self.made(name, moment) {
            Ok(made) if made.each == record.made.each => None,
            Ok(made) => made
                .each
                .iter()
                .find(|(path, digest)| record.made.each.get(*path) != Some(*digest))
                .map(|(path, _)| path.clone())
                .or_else(|| {
                    record
                        .made
                        .each
                        .keys()
                        .find(|path| !made.each.contains_key(*path))
                        .cloned()
                }),
            Err(_) => record
                .made
                .each
                .keys()
                .find(|path| !self.root.join(path).exists())
                .or_else(|| record.made.each.keys().next())
                .cloned()
                .or_else(|| taken(&block.writes).next().map(|glob| glob.glob.clone())),
        }
    }

    fn first_of(
        &self,
        block: &Block,
        changed: &[&String],
        record: Option<&Record>,
        moment: &Moment,
    ) -> Result<Option<String>, String> {
        let first = |counts: &dyn Fn(&str) -> bool| {
            let first = changed.iter().find(|path| counts(path));
            first.map(|path| (**path).clone())
        };
        let filled = self.filled(block)?;
        let said = self.said(block, &filled);
        let before = record.iter().flat_map(|record| &record.inputs);
        let before: BTreeSet<&Path> = before.map(|stamp| stamp.key().0).collect();
        // What is gone is in no list of today, so the names in the config say it.
        let named = chosen(&block.selectors());
        let gone = |path: &str| {
            let named = named.as_ref().is_some_and(|named| named.holds(path));
            named && !self.root.join(path).exists()
        };
        let known = |path: &str| said.holds(path) || before.contains(Path::new(path)) || gone(path);
        if let Some(path) = first(&known) {
            return Ok(Some(path));
        }
        let scripts = self.scripts_behind((block, &filled), moment)?;
        let in_code = |code: &Code| first(&|path| code.files.contains(&self.root.join(path)));
        let path = in_code(&scripts);
        if path.is_some() || !changed.iter().any(|path| may_be_code(block, path)) {
            return Ok(path);
        }
        let names = moment.names(self.loaded)?;
        let standing = record.and_then(|record| self.standing(block, record, moment));
        match standing {
            Some(code) => Ok(in_code(code)),
            None => Ok(in_code(&self.of_language((block, &filled), names)?)),
        }
    }

    /// A file that Git ignores and that the block's last run counted (from `reads` or a script).
    /// No list of Git changes holds it.
    fn ignored_moved(&self, block: &Block, record: &Record, moment: &Moment) -> Option<String> {
        let names = moment.names(self.loaded).ok()?;
        let makes = self.makes(block);
        let ignored = record.inputs.iter().filter_map(|stamp| {
            let (path, kind) = stamp.key();
            if kind != InputKind::Content {
                return None;
            }
            let text = slashes(path)?;
            if names.all.binary_search(&text).is_ok() || makes(&text) {
                return None;
            }
            Some((text, stamp))
        });
        for (name, stamp) in ignored {
            let path = self.root.join(&name);
            let now = recheck_input(self.root, path, InputKind::Content, Some(stamp));
            if now.is_err() || now.is_ok_and(|now| now.digest() != stamp.digest()) {
                return Some(name);
            }
        }
        None
    }

    /// Whether the block writes a path itself, so it is no input of it.
    pub(super) fn makes(&self, block: &Block) -> impl Fn(&str) -> bool + use<> {
        let writes = chosen(&block.writes);
        move |path| writes.as_ref().is_some_and(|writes| writes.holds(path))
    }

    /// The files of the project that the commands name.
    pub(super) fn scripts(&self, block: &Block, filled: &Filled) -> BTreeSet<String> {
        let mut named = self.named_by(block, filled);
        named.retain(|path| self.root.join(path).is_file());
        named
    }

    /// The files and folders of the project that the commands and the variables name, whether or not
    /// they are there, but never the whole project.
    fn named_by(&self, block: &Block, filled: &Filled) -> BTreeSet<String> {
        let texts = filled.run.iter().flatten().chain(filled.env.values());
        let mut found = BTreeSet::new();
        let folder = self.root.join(&block.root);
        for word in texts.flat_map(|text| each_word(text)) {
            let paths = named_paths(self.root, &folder, word);
            found.extend(paths.iter().filter_map(|path| slashes(path)));
        }
        found
    }

    /// `word` of a command as a file or folder of the project, when it is one.
    pub(super) fn named(&self, block: &Block, word: &str) -> Option<String> {
        if word.is_empty() || word.contains(['\0', '\n']) {
            return None;
        }
        let word = match Path::new(word).is_absolute() {
            true => word.to_owned(),
            false => format!("{}/{word}", block.root),
        };
        let word = if Path::new(&word).starts_with(self.root) {
            &word
        } else {
            word.trim_start_matches('/')
        };
        let path = project_path(self.root, word)?;
        let named = !path.is_empty() && self.root.join(&path).exists();
        named.then_some(path)
    }
}

fn chosen(globs: &[Pattern]) -> Option<Chosen> {
    Chosen::new(globs, "a recipe's files", &mut Vec::new())
}

/// The names in `reads` that are no patterns.
fn plain(block: &Block) -> impl Iterator<Item = &String> {
    let globs = taken(&block.reads).map(|glob| &glob.glob);
    globs.filter(|glob| !files::is_glob(glob))
}
