//! What a checkout writes down of a block at its end: hashes, and never a copy of a file.

use super::code::Code;
use super::evidence::Evidence;
use super::{Blocks, files};
use fastgate_cache::input::InputStamp;
use fastgate_workspace::select::chosen::taken;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One block's last end in this checkout.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Record {
    /// The key of everything that it depended on. `None` when its inputs moved while it ran, or
    /// when nobody can tell what they are.
    pub(super) key: Option<String>,
    /// Why nobody can tell what they are.
    #[serde(default)]
    pub(super) unknown: Option<String>,
    /// The digest of what is no file in that key, such as its commands.
    pub(super) settings: String,
    /// The files in that key. Their times and sizes spare reading them again.
    pub(super) inputs: Vec<InputStamp>,
    /// The code that its language found, and what says that it is still all of it.
    pub(super) code: Option<Code>,
    pub(super) made: Files,
    /// The grant under which it ran or was found kept.
    pub(super) grant: Option<String>,
    /// How its last run failed. Then nothing of it is kept.
    pub(super) failed: Option<Failure>,
    /// The values that a run has now, or had when it was gone before its cleanup.
    #[serde(default)]
    pub(super) open: Option<BTreeMap<String, String>>,
}

/// What a run of a block starts with.
pub(super) struct Open {
    /// The values of a run before that is gone and never cleaned up.
    pub(super) left: Option<BTreeMap<String, String>>,
    pub(super) given: Result<BTreeMap<String, String>, String>,
}

/// The files that a block made.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Files {
    /// The digest of each one's content, by its path.
    pub(super) each: BTreeMap<String, String>,
    /// The digest of their names, sizes and times, unless one is too new to rest on them.
    pub(super) seen: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Failure {
    /// `None` when its log says it.
    pub(super) why: Option<String>,
    pub(super) log: PathBuf,
}

impl Blocks<'_> {
    pub(super) fn record(&self, name: &str) -> Option<Record> {
        self.store.get(&selector(name))
    }

    /// A record that cannot be written has the block run again.
    pub(super) fn keep(&self, name: &str, record: &Record) {
        let _ = self.store.keep(&selector(name), record);
    }

    /// Writes down that the block runs now, so that a run that is gone is cleaned up by the next
    /// one, and gives the values that it runs with.
    pub(super) fn begin(&self, name: &str, record: Option<&Record>, folder: &Path) -> Open {
        let block = self.block(name);
        let left = record.and_then(|record| record.open.clone());
        let given = crate::requested::values(&block.request, folder);
        let open = given.clone().ok().filter(|_| !block.cleanup.is_empty());
        self.keep(
            name,
            &Record {
                open,
                ..Record::default()
            },
        );
        Open { left, given }
    }

    /// Whether another part of this grant's work already ran or checked the block.
    pub(super) fn settled(&self, record: &Record) -> bool {
        self.grant.is_some() && record.grant == self.grant
    }

    /// Writes down that the block was found kept, when that spares a later look something.
    pub(super) fn settle(&self, name: &str, record: &Record, evidence: Evidence) {
        let news = self.grant.is_some() || evidence.read > 0 || record.made.seen.is_none();
        if !news {
            return;
        }
        let made = self.made(name, Some(record));
        self.keep(
            name,
            &Record {
                key: Some(evidence.key),
                unknown: None,
                settings: evidence.settings,
                inputs: evidence.inputs,
                code: evidence.code,
                made: made.unwrap_or_else(|_| record.made.clone()),
                grant: self.grant.clone(),
                failed: None,
                open: None,
            },
        );
    }

    /// The files that the block makes, as they are now.
    pub(super) fn made(&self, name: &str, record: Option<&Record>) -> Result<Files, String> {
        let writes = &self.block(name).writes;
        let found = files::list(self.root, writes, files::Caches::Count)?;
        for glob in taken(writes).filter(|glob| !files::is_glob(&glob.glob)) {
            if !found.iter().any(|path| files::covers(&glob.glob, path)) {
                return Err(format!("`{}`, which it makes, is not there", glob.glob));
            }
        }
        if found.is_empty() && !writes.is_empty() {
            return Err("none of the files that it makes is there".into());
        }
        files::look(self.root, &found, record.map(|record| &record.made))
    }
}

fn selector(name: &str) -> String {
    format!("recipe v1 {name}")
}
