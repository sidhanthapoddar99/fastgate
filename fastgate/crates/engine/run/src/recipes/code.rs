//! The code that a block builds or runs: the packages with all that they use, or a script with all
//! that it imports or starts. The answer holds for as long as no file that it came
//! from changed and Git lists the same names, so an unchanged block asks no tool.

mod built;
mod followed;

use super::Blocks;
use super::record::Record;
use crate::verdict_cache::{Behind, checkout, git_state};
use fastgate_cache::files::Files;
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
    /// The programs that its scripts call.
    pub(super) calls: BTreeSet<String>,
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
    files: OnceCell<Result<Arc<Files>, String>>,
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

    /// The moment at which someone looked at the checkout already.
    pub(super) fn at(files: &Arc<Files>) -> Self {
        Self {
            names: OnceCell::new(),
            files: Ok(Arc::clone(files)).into(),
        }
    }

    fn files(&self, loaded: &Loaded, index: &Path) -> Result<&Files, String> {
        let look = || checkout(loaded, index).map(Arc::new);
        let files = self.files.get_or_init(look).as_ref();
        files.map(|files| &**files).map_err(Clone::clone)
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
        let mut found = match block.language {
            Some(language @ (CodeLanguage::Rust | CodeLanguage::Go)) => {
                match block.packages.is_empty() {
                    true => Code::default(),
                    false => self.built(language, (block, filled), names)?,
                }
            }
            Some(language) => self.followed(language, (block, filled), names)?,
            None => Code::default(),
        };
        found.names.clone_from(&names.digest);
        self.scripted((block, filled), (names, moment), &mut found)?;
        Ok(found)
    }

    /// Adds each script that a command names or that such a script starts. Where one builds a name
    /// only when it runs, any file may be it.
    fn scripted(
        &self,
        (block, filled): (&Block, &Filled),
        (names, moment): (&Names, &Moment),
        code: &mut Code,
    ) -> Result<(), String> {
        let files = moment.files(self.loaded, &self.index)?;
        let folder = self.root.join(&block.root);
        let commands = filled
            .run
            .iter()
            .map(|words| (folder.clone(), words.clone()));
        let env = self.environment(filled);
        let behind = Behind::look((self.loaded, files), commands, &env);
        let made = |path: &Path| {
            let own = path.strip_prefix(self.root).ok().and_then(Path::to_str);
            own.is_some_and(|own| self.makes(block, own))
        };
        for script in behind.scripts.into_iter().filter(|path| !made(path)) {
            code.from.insert(script.clone());
            code.files.insert(script);
        }
        if !behind.computed.is_empty() {
            let all = names.all.iter().filter(|name| !self.makes(block, name));
            all.for_each(|name| code.take(self.root, name));
        }
        if let Some(branch) = behind.git {
            let state = git_state(self.loaded, &self.index, branch)?;
            code.facts.push(("git".to_owned(), state));
            code.names.clear();
        }
        code.calls = behind.programs;
        Ok(())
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
