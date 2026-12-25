//! The code that a block builds or runs: the packages with all that they use, or a script with all
//! that it imports or starts. The answer holds for as long as no file that it came
//! from changed and Git lists the same names, so an unchanged block asks no tool.

mod built;
mod followed;
mod included;

pub(super) use followed::may_be_code;

use super::Blocks;
use super::evidence::Stamps;
use super::moment::{Moment, Names};
use super::record::{Record, texts};
use crate::verdict_cache::Behind;
use fastgate_workspace::config::{Block, CodeLanguage, Filled};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What the scripts of a block and its language found for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Code {
    /// The digest of every name that Git listed then.
    names: String,
    /// Whether a script asks Git for more than files, and then whether the branch counts. No file
    /// says that, so each look asks it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git: Option<bool>,
    /// The files that say which ones belong to it, such as each manifest or each script.
    #[serde(with = "texts::paths")]
    pub(super) from: BTreeSet<PathBuf>,
    /// All of its files, those of `from` too.
    #[serde(with = "texts::paths")]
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

/// What the facts call a link to a folder, and what Git says beside the files.
const LINK: &str = "link ";
const GIT: &str = "git";

fn led(link: &Path) -> String {
    let to = std::fs::read_link(link).unwrap_or_default();
    to.to_string_lossy().into_owned()
}

impl Code {
    /// Counts one file that Git lists. A link to a folder counts by where it leads, because Git
    /// lists nothing behind it.
    fn take(&mut self, (root, names): (&Path, &Names), name: &str) {
        let path = root.join(name);
        if names.leads_to_folder(root, name) {
            self.facts.push((format!("{LINK}{name}"), led(&path)));
        } else {
            self.files.insert(path);
        }
    }

    /// What Git said beside the files, when that counts, and whether the branch did.
    pub(super) fn git(&self) -> Option<(bool, &str)> {
        let mut facts = self.facts.iter();
        let (_, said) = facts.find(|(name, _)| name == GIT)?;
        Some((self.git?, said))
    }

    /// Whether Git lists the same names now, and each link to a folder leads where it led.
    fn stands(&self, root: &Path, names: &Names) -> bool {
        let mut links = self.facts.iter();
        self.names == names.digest
            && links.all(|(fact, to)| {
                let name = fact.strip_prefix(LINK);
                name.is_none_or(|name| led(&root.join(name)) == *to)
            })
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
        let names = moment.names(self.loaded)?;
        let mut found = match prior.filter(|prior| prior.stands(self.root, names)) {
            Some(prior) => prior.clone(),
            None => {
                let mut found = self.of_language((block, filled), names)?;
                found.names.clone_from(&names.digest);
                found.git = self.scripted((block, filled), moment, &mut found)?;
                found
            }
        };
        if let Some(branch) = found.git {
            let state = moment.git(self.loaded, branch)?;
            found.facts.retain(|(name, _)| name != GIT);
            found.facts.push((GIT.to_owned(), state));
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
            let names = moment.names(self.loaded)?;
            let all = names.all.iter().filter(|name| !makes(name));
            all.for_each(|name| code.take((self.root, names), name));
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
        moment: &Moment,
    ) -> Option<&'r Code> {
        let code = record.code.as_ref()?;
        let names = moment.names(self.loaded).ok()?;
        let settings = self.settings(block, moment).ok()?;
        let same = code.stands(self.root, names) && settings == record.settings;
        (same && Stamps::new(self.loaded, &record.inputs, moment).hold(code)).then_some(code)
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
