//! The code that a block builds or runs: the packages with all that they use, or a script with all
//! that it imports or starts. The answer holds for as long as no file that it came
//! from changed and Git lists the same names, so an unchanged block asks no tool.

mod built;
mod followed;
mod included;

pub(super) use followed::may_be_code;

use super::Blocks;
use super::evidence::Stamps;
use super::record::Record;
use crate::verdict_cache::{Behind, Look, git_state, look};
use fastgate_cache::input::{InputKind, InputStamp};
use fastgate_cache::outputs::cache_name;
use fastgate_workspace::config::{Block, CodeLanguage, Filled, Loaded};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What the scripts of a block and its language found for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Code {
    /// The digest of every name that Git listed then. Empty when the answer holds for one look
    /// alone, because it rests on more than files.
    names: String,
    /// The files that say which ones belong to it, such as each manifest or each script.
    pub(super) from: BTreeSet<PathBuf>,
    /// All of its files, those of `from` too.
    pub(super) files: BTreeSet<PathBuf>,
    /// The places in its scripts that hide a name, so that every file counts.
    pub(super) hidden: BTreeSet<String>,
    /// The programs that its scripts call.
    pub(super) calls: BTreeSet<String>,
    /// What no file holds, such as the compiler's version.
    pub(super) facts: Vec<(String, String)>,
    /// What its Rust code takes in as it is compiled.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    included: included::Included,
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
    look: OnceCell<Result<Arc<Look>, String>>,
}

/// Every file that Git tracks or would add, from the project's main folder.
pub(super) struct Names {
    pub(super) all: Vec<String>,
    digest: String,
}

impl Moment {
    pub(super) fn names(&self, root: &Path) -> Result<&Names, String> {
        let ask = || {
            let known = self.look.get().and_then(|look| look.as_ref().ok()?.names());
            let mut all = match known {
                Some(known) => known.to_vec(),
                None => {
                    let repo = fastgate_workspace::git::Repo::open(root);
                    let all = repo.and_then(|repo| repo.files());
                    all.map_err(|why| why.cause)?
                }
            };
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

    /// The moment at which someone looked at the checkout already, when there is one.
    pub(super) fn at(look: Option<&Arc<Look>>) -> Self {
        let known = look.map(|look| OnceCell::from(Ok(Arc::clone(look))));
        Self {
            names: OnceCell::new(),
            look: known.unwrap_or_default(),
        }
    }

    fn look(&self, loaded: &Loaded) -> Result<&Look, String> {
        let look = self.look.get_or_init(|| look(loaded).map(Arc::new));
        look.as_deref().map_err(Clone::clone)
    }
}

impl Blocks<'_> {
    /// The code of a block: what its language finds, and each script behind its commands. `prior`
    /// is the last answer, when no file that it came from has changed.
    pub(super) fn code(
        &self,
        (block, filled): (&Block, &Filled),
        prior: Option<&Code>,
        moment: &Moment,
    ) -> Result<Code, String> {
        let names = moment.names(self.root)?;
        if let Some(prior) = prior.filter(|prior| prior.names == names.digest) {
            return Ok(prior.clone());
        }
        let mut found = self.of_language((block, filled), names)?;
        found.names.clone_from(&names.digest);
        if let Some(branch) = self.scripted((block, filled), moment, &mut found)? {
            let state = git_state(self.loaded, &self.index, branch)?;
            found.facts.push(("git".to_owned(), state));
            found.names.clear();
        }
        Ok(found)
    }

    /// What the block's language finds.
    pub(super) fn of_language(
        &self,
        (block, filled): (&Block, &Filled),
        names: &Names,
    ) -> Result<Code, String> {
        match block.language {
            None => Ok(Code::default()),
            Some(CodeLanguage::Rust | CodeLanguage::Go) if block.packages.is_empty() => {
                Ok(Code::default())
            }
            Some(language @ (CodeLanguage::Rust | CodeLanguage::Go)) => {
                self.built(language, (block, filled), names)
            }
            Some(language) => self.followed(language, (block, filled), names),
        }
    }

    /// Adds each script that a command names or that such a script starts. Where one builds a name
    /// only when it runs, any file may be it, unless `reads` says what the block opens. Gives
    /// whether what Git says counts, as [`Behind::git`] does.
    fn scripted(
        &self,
        (block, filled): (&Block, &Filled),
        moment: &Moment,
        code: &mut Code,
    ) -> Result<Option<bool>, String> {
        let folder = self.root.join(&block.root);
        let commands = filled.run.iter();
        let commands = commands.map(|words| (folder.clone(), words.clone()));
        let env = self.environment(filled);
        let look = moment.look(self.loaded)?;
        let behind = Behind::look(look, commands, &env, block.has_reads);
        let makes = self.makes(block);
        let made = |path: &Path| {
            let own = path.strip_prefix(self.root).ok().and_then(Path::to_str);
            own.is_some_and(&makes)
        };
        for script in behind.scripts.iter().filter(|path| !made(path)) {
            code.from.insert(script.clone());
            code.files.insert(script.clone());
        }
        if !behind.computed.is_empty() {
            let all = moment.names(self.root)?.all.iter();
            all.filter(|name| !makes(name))
                .for_each(|name| code.take(self.root, name));
        }
        let git = behind.git();
        code.calls = behind.programs;
        code.hidden = behind.computed;
        Ok(git)
    }

    /// The answer of `record` about the block's language, when it still stands.
    pub(super) fn standing<'r>(
        &self,
        block: &Block,
        record: &'r Record,
        names: &Names,
    ) -> Option<&'r Code> {
        let code = record.code.as_ref()?;
        let same = code.names == names.digest && self.settings(block).ok()? == record.settings;
        (same && Stamps::new(self.root, Some(record)).hold(code, record)).then_some(code)
    }

    /// Only the scripts behind the block's commands, with every file where one hides a name.
    pub(super) fn scripts_behind(
        &self,
        block: (&Block, &Filled),
        moment: &Moment,
    ) -> Result<Code, String> {
        let mut found = Code::default();
        self.scripted(block, moment, &mut found)?;
        Ok(found)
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
