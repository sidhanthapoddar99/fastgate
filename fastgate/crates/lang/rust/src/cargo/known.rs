//! What Cargo said of the workspaces earlier in this command, for its later questions and for the
//! workers it starts.
//!
//! Every process of a command makes its selection again, because files can change while the command
//! waits in the queue. Cargo's full answer takes most of that time, so it is taken again while a
//! new call would say the same: the same words, folder and variables, the same Cargo, and
//! everything the answer rests on unchanged. Anything unsure asks Cargo again. The answers live in
//! memory and in the reports this command hands its workers, never on disk for another command.

use crate::metadata::{graph::Metadata, proof};
use crate::runner::shared;
use fastgate_base::sync::lock;
use fastgate_run::language::ToolQuery;
use fastgate_run::verdict_cache::ask_tool;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// An answer, with the digest of what had to hold for it.
#[derive(Serialize, Deserialize)]
struct Answer {
    proof: String,
    inventory: Metadata,
}

/// The command's answers by their question. Who asked does not matter, because every use proves
/// the answer anew.
static ANSWERS: Mutex<BTreeMap<String, Answer>> = Mutex::new(BTreeMap::new());

/// Every answer this process holds, for a worker to [`receive`]. Empty when it holds none.
pub fn answers() -> Vec<u8> {
    let held = lock(&ANSWERS);
    if held.is_empty() {
        return Vec::new();
    }
    serde_json::to_vec(&*held).unwrap_or_default()
}

/// Takes over the [`answers`] of the process that started this one.
pub fn receive(answers: &[u8]) {
    if let Ok(answers) = serde_json::from_slice::<BTreeMap<String, Answer>>(answers) {
        lock(&ANSWERS).extend(answers);
    }
}

/// A question to Cargo, with what holds before it is asked.
pub(super) struct Question {
    key: String,
    cargo: String,
    configs: proof::Stamps,
    before: (i64, i64),
}

impl Question {
    /// The question that asks Cargo `words` from `cwd` in this process's environment. `None` when
    /// Cargo does not say within `limit` which one it is, or a config cannot be read.
    pub(super) fn new(cwd: &Path, words: &[String], limit: Duration) -> Option<Self> {
        let before = proof::quiet_before_now();
        let variables = shared::cargo_variables(std::env::vars_os(), |_| None);
        Some(Self {
            key: shared::key("", cwd, words, &[], &BTreeMap::new(), &variables),
            before,
            cargo: version(cwd, limit)?,
            configs: proof::configs(cwd, before)?,
        })
    }

    /// An earlier answer, when a new call would say the same.
    pub(super) fn known(&self) -> Option<Metadata> {
        let held = lock(&ANSWERS);
        let answer = held.get(&self.key)?;
        (self.proof(&answer.inventory, None)? == answer.proof).then(|| answer.inventory.clone())
    }

    /// Keeps the answer `inventory` that Cargo gave after this question was made.
    pub(super) fn keep(self, inventory: &Metadata) {
        if let Some(proof) = self.proof(inventory, Some(self.before)) {
            let inventory = inventory.clone();
            lock(&ANSWERS).insert(self.key, Answer { proof, inventory });
        }
    }

    fn proof(&self, inventory: &Metadata, before: Option<(i64, i64)>) -> Option<String> {
        let workspace = proof::workspace(inventory, before)?;
        let bytes = serde_json::to_vec(&(&self.cargo, &self.configs, workspace)).ok()?;
        Some(fastgate_base::hex::encode(Sha256::digest(bytes)))
    }
}

/// Which Cargo answers in `cwd`. A proxy's own file stays the same when the toolchain behind it
/// changes, so Cargo says it itself. A toolchain that is not installed is no answer.
fn version(cwd: &Path, limit: Duration) -> Option<String> {
    let query = ToolQuery {
        program: "cargo".into(),
        args: vec!["-vV".into()],
        cwd: cwd.to_owned(),
    };
    let given = std::env::vars_os();
    let mut env: BTreeMap<_, _> = given
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    env.insert("RUSTUP_AUTO_INSTALL".into(), "0".into());
    ask_tool(&query, &env, limit).ok()
}
