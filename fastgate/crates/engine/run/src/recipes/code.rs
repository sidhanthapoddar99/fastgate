//! The code that a block builds or runs, as its language finds it: the packages with all that they
//! use, or a script with all that it imports. The answer holds for as long as no file that it came
//! from changed and Git lists the same names, so an unchanged block asks no tool.

mod built;
mod followed;

use super::Blocks;
use super::record::Record;
use fastgate_cache::input::{InputKind, InputStamp};
use fastgate_cache::outputs::cache_name;
use fastgate_workspace::config::{Block, CodeLanguage, Filled};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What a language found for a block.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Code {
    /// The digest of every name that Git listed then.
    names: String,
    /// The files that say which ones belong to it, such as each manifest or each script.
    pub(super) from: BTreeSet<PathBuf>,
    /// All of its files, those of `from` too.
    pub(super) files: BTreeSet<PathBuf>,
    /// What no file holds, such as the compiler's version.
    pub(super) facts: Vec<(String, String)>,
}

impl Code {
    /// Counts one file that Git lists. A link to a folder counts by where it leads, because Git
    /// lists nothing behind it.
    fn take(&mut self, root: &Path, name: &str) {
        let path = root.join(name);
        if path.is_dir() {
            let led = std::fs::read_link(&path).unwrap_or_default();
            let led = led.to_string_lossy().into_owned();
            self.facts.push((format!("link {name}"), led));
        } else {
            self.files.insert(path);
        }
    }
}

/// One look at the project. Every block of the look takes the same names from it.
#[derive(Default)]
pub(crate) struct Moment {
    names: OnceCell<Result<Names, String>>,
}

/// Every file that Git tracks or would add, from the project's main folder.
struct Names {
    all: Vec<String>,
    digest: String,
}

impl Moment {
    fn names(&self, root: &Path) -> Result<&Names, String> {
        let ask = || {
            let repo = fastgate_workspace::git::Repo::open(root);
            let all = repo.and_then(|repo| repo.files());
            let mut all = all.map_err(|why| why.cause)?;
            // A project may not ignore what its tools leave, such as Python's compiled files.
            all.retain(|name| !name.split('/').any(cache_name));
            let mut hash = Sha256::new();
            for name in &all {
                hash.update(name.as_bytes());
                hash.update([0]);
            }
            let digest = fastgate_base::hex::encode(hash.finalize());
            Ok(Names { all, digest })
        };
        self.names.get_or_init(ask).as_ref().map_err(Clone::clone)
    }
}

impl Blocks<'_> {
    /// The code of a block that names its language. `None` where its `reads` alone say what
    /// counts. `prior` is the last answer, when no file that it came from has changed.
    pub(super) fn code(
        &self,
        (block, filled): (&Block, &Filled),
        prior: Option<&Code>,
        moment: &Moment,
    ) -> Result<Option<Code>, String> {
        let Some(language) = block.language else {
            return Ok(None);
        };
        let packages = matches!(language, CodeLanguage::Rust | CodeLanguage::Go);
        if packages && block.packages.is_empty() {
            return Ok(None);
        }
        let names = moment.names(self.root)?;
        if let Some(prior) = prior.filter(|prior| prior.names == names.digest) {
            return Ok(Some(prior.clone()));
        }
        let found = match packages {
            true => self.built(language, (block, filled), names)?,
            false => self.followed(language, (block, filled), names)?,
        };
        Ok(Some(Code {
            names: names.digest.clone(),
            ..found
        }))
    }
}

/// Whether each of `stamps` that `counts` is as `record` holds it.
pub(super) fn same<'s>(stamps: impl IntoIterator<Item = &'s InputStamp>, record: &Record) -> bool {
    let before: BTreeMap<(&Path, InputKind), &[u8; 32]> = record
        .inputs
        .iter()
        .map(|stamp| (stamp.key(), stamp.digest()))
        .collect();
    let mut stamps = stamps.into_iter();
    stamps.all(|stamp| before.get(&stamp.key()) == Some(&stamp.digest()))
}
