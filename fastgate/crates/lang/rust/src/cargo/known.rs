//! What Cargo said of the workspaces earlier, for later questions in this command, for the workers
//! it starts and for later commands.
//!
//! Every process of a command makes its selection again, because files can change while the command
//! waits in the queue, and every run's runner asks Cargo for its workspace. Cargo's answer takes
//! most of that time, so it is taken again while a new call would say the same: the same words,
//! folder and variables, the same Cargo, and everything the answer rests on unchanged since before
//! Cargo was asked. Anything unsure asks Cargo again. The answers live in memory, in the reports a
//! command hands its workers, and in the folder [`keep_on_disk`] names, where every later use
//! proves an answer anew before it takes it, as a use in the same command does.

use crate::metadata::{graph::Metadata, proof};
use crate::runner::shared;
use fastgate_base::fs::file::quiet_before;
use fastgate_base::sync::lock;
use fastgate_run::language::ToolQuery;
use fastgate_run::verdict_cache::ask_tool;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// The most bytes one kept answer may take on disk; a bigger one is asked again.
const MAX_BYTES: usize = 64 << 20;
/// A kept answer that no command wrote again for this long is removed.
const UNUSED: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// An answer, with the digest of what had to hold for it.
#[derive(Serialize, Deserialize)]
struct Answer<T> {
    proof: String,
    inventory: T,
}

/// An answer that says which workspace it describes, so its proof can be made.
pub(crate) trait Workspace {
    /// The workspace the answer describes, `None` when it cannot be read out of it.
    fn workspace(&self) -> Option<Cow<'_, Metadata>>;
}

impl Workspace for Metadata {
    fn workspace(&self) -> Option<Cow<'_, Metadata>> {
        Some(Cow::Borrowed(self))
    }
}

/// The command's answers by their question. Who asked does not matter, because every use proves
/// the answer anew.
static ANSWERS: Mutex<BTreeMap<String, Answer<Metadata>>> = Mutex::new(BTreeMap::new());

/// The manifests that Cargo gave no answer for in time. No process of a run asks for one again: each
/// would wait as long, and one that got its answer after all would narrow a target that the process
/// before it did not. No later run knows of them.
static IN_VAIN: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// Where this process keeps answers for later commands, when it may.
static ON_DISK: Mutex<Option<PathBuf>> = Mutex::new(None);

/// A dependency's manifest can lie outside the checkout. The workspace
/// that selected tests before admission still needs to cover that edit.
pub fn workspace_moved(since: SystemTime) -> bool {
    let before = fastgate_base::time::unix(since);
    lock(&ANSWERS)
        .values()
        .any(|answer| proof::workspace(&answer.inventory, before).is_none())
}

/// Every answer this process holds and what it waited for in vain, for a worker to [`receive`].
/// Empty when there is neither.
pub fn answers() -> Vec<u8> {
    let (held, in_vain) = (lock(&ANSWERS), lock(&IN_VAIN));
    if held.is_empty() && in_vain.is_empty() {
        return Vec::new();
    }
    serde_json::to_vec(&(&*held, &*in_vain)).unwrap_or_default()
}

/// Takes over the [`answers`] of the process that started this one.
pub fn receive(answers: &[u8]) {
    type Told = (BTreeMap<String, Answer<Metadata>>, BTreeSet<PathBuf>);
    if let Ok((answers, in_vain)) = serde_json::from_slice::<Told>(answers) {
        lock(&ANSWERS).extend(answers);
        lock(&IN_VAIN).extend(in_vain);
    }
}

/// Whether this process, or one before it in the run, got no answer for `manifest` in time.
pub(super) fn in_vain(manifest: &Path) -> bool {
    lock(&IN_VAIN).contains(manifest)
}

pub(super) fn note_in_vain(manifest: &Path) {
    lock(&IN_VAIN).insert(manifest.to_owned());
}

/// Keeps this process's answers in `folder` for later commands, and reads theirs from it. The
/// folder is made on the first answer kept there.
pub fn keep_on_disk(folder: PathBuf) {
    *lock(&ON_DISK) = Some(folder);
}

/// A question to Cargo, with what holds before it is asked.
pub(crate) struct Question {
    key: String,
    cargo: String,
    configs: proof::Stamps,
    before: (i64, i64),
    /// The folder of answers kept for later commands, when this process keeps them.
    kept: Option<PathBuf>,
}

impl Question {
    /// The question that asks Cargo `words` from `cwd` in this process's environment. `None` when
    /// Cargo does not say within `limit` which one it is, or a config cannot be read.
    pub(crate) fn new(cwd: &Path, words: &[String], limit: Duration) -> Option<Self> {
        let variables = shared::cargo_variables(std::env::vars_os(), |_| None);
        let key = shared::key(
            "",
            (cwd, Path::new("")),
            words,
            &[],
            &BTreeMap::new(),
            &variables,
        );
        let given = std::env::vars_os();
        let env = given.filter_map(|(name, value)| Some((name.into_string().ok()?, value)));
        Self::keyed(key, cwd, env.collect(), limit, |_| None)
    }

    /// The question under `key`, asked from `cwd` with Cargo seeing exactly `env`. `key` must hold
    /// the words, the folder and every variable Cargo reads.
    pub(crate) fn keyed(
        key: String,
        cwd: &Path,
        env: BTreeMap<String, OsString>,
        limit: Duration,
        initial: impl FnOnce(&ToolQuery) -> Option<String>,
    ) -> Option<Self> {
        // A file as new as this call may have changed after Cargo read it.
        let before = quiet_before(SystemTime::now());
        let configs = proof::configs_with(cwd, before, |name| env.get(name).cloned())?;
        let query = ToolQuery::new("cargo", ["-vV"], cwd);
        Some(Self {
            key,
            before,
            cargo: initial(&query).or_else(|| version(&query, env, limit))?,
            configs,
            kept: lock(&ON_DISK).clone(),
        })
    }

    /// An earlier answer, when a new call would say the same.
    pub(crate) fn known(&self) -> Option<Metadata> {
        if let Some(answer) = lock(&ANSWERS).get(&self.key) {
            return self.holds(answer).then(|| answer.inventory.clone());
        }
        let answer = self.read::<Metadata>()?;
        let inventory = answer.inventory.clone();
        lock(&ANSWERS).insert(self.key.clone(), answer);
        Some(inventory)
    }

    /// Keeps the answer `inventory` that Cargo gave after this question was made.
    pub(crate) fn keep(self, inventory: &Metadata) {
        if let Some(proof) = self.proof(inventory, Some(self.before)) {
            let answer = Answer {
                proof,
                inventory: inventory.clone(),
            };
            self.store(&answer);
            lock(&ANSWERS).insert(self.key, answer);
        }
    }

    /// The answer an earlier command kept on disk, when a new call would say the same.
    pub(crate) fn recall<T: DeserializeOwned + Workspace>(&self) -> Option<T> {
        self.read().map(|answer| answer.inventory)
    }

    /// Keeps `inventory`, which Cargo gave after this question was made, on disk for later
    /// commands, when every file its workspace rests on is older than the question.
    pub(crate) fn remember<T: Serialize + Workspace>(&self, inventory: &T) {
        let workspace = inventory.workspace();
        let proof = workspace.and_then(|view| self.proof(&view, Some(self.before)));
        if let Some(proof) = proof {
            self.store(&Answer { proof, inventory });
        }
    }

    /// The answer kept on disk for this question, when a new call would say the same.
    fn read<T: DeserializeOwned + Workspace>(&self) -> Option<Answer<T>> {
        let path = self.on_disk()?;
        let bytes = fastgate_base::fs::regular::read(&path, MAX_BYTES).ok()??;
        let answer: Answer<T> = serde_json::from_slice(&bytes).ok()?;
        self.holds(&answer).then_some(answer)
    }

    /// Whether `answer` is what a new call would say.
    fn holds<T: Workspace>(&self, answer: &Answer<T>) -> bool {
        let workspace = answer.inventory.workspace();
        let proof = workspace.and_then(|view| self.proof(&view, None));
        proof.is_some_and(|proof| proof == answer.proof)
    }

    fn proof(&self, inventory: &Metadata, before: Option<(i64, i64)>) -> Option<String> {
        let workspace = proof::workspace(inventory, before)?;
        let bytes = serde_json::to_vec(&(&self.cargo, &self.configs, workspace)).ok()?;
        Some(fastgate_base::hex::encode(Sha256::digest(bytes)))
    }

    /// Writes `answer` where later commands look for it. A write that fails only leaves the next
    /// command to ask Cargo.
    fn store<T: Serialize>(&self, answer: &Answer<T>) {
        let Some(path) = self.on_disk() else {
            return;
        };
        let Some(folder) = path.parent() else {
            return;
        };
        let made = fastgate_base::fs::atomic::private_dir_builder()
            .recursive(true)
            .create(folder);
        if made.is_err() {
            return;
        }
        if let Ok(bytes) = serde_json::to_vec(answer)
            && bytes.len() <= MAX_BYTES
            && fastgate_base::fs::atomic::write_unflushed(&path, &bytes).is_ok()
        {
            prune(folder, &path);
        }
    }

    /// Where the answer to this question is kept for later commands.
    fn on_disk(&self) -> Option<PathBuf> {
        let folder = self.kept.as_ref()?;
        Some(folder.join(format!("{}.json", self.key)))
    }
}

/// Removes the answers in `folder` that no command wrote for a week, but `kept`.
fn prune(folder: &Path, kept: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age > UNUSED);
        if old && path != kept && path.extension().is_some_and(|ext| ext == "json") {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Which Cargo answers `query` when it sees `env`. A proxy's own file stays the same when the
/// toolchain behind it changes, so Cargo says it itself. A toolchain that is not installed is no
/// answer. A value that is not text is left out, as every question leaves it out.
fn version(query: &ToolQuery, env: BTreeMap<String, OsString>, limit: Duration) -> Option<String> {
    let env: BTreeMap<String, String> = env
        .into_iter()
        .filter_map(|(name, value)| Some((name, value.into_string().ok()?)))
        .collect();
    ask_tool(query, &env, limit).ok()
}

#[cfg(test)]
#[path = "known/tests.rs"]
mod tests;
