//! A detached service outlives a killed worker. The queue keeps a receipt
//! until the pinned cleanup commands have proved retirement.
mod plan;
use super::ResourceGrant;
use fastgate_base::fs::{
    atomic::{self, Written},
    claimed::Claimed,
    dir::Dir,
    flock::{self, FileLock},
};
use fastgate_exec::process::capture::Session;
use fastgate_resources::{Entry, Journal};
use fastgate_store::Area;
use fastgate_workspace::config::{Loaded, keys::resource::Bindings};
use plan::Plan;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const MAX: usize = 1024 * 1024;
const RECORD: &str = "stop.json";

fn digest(bytes: &[u8]) -> String {
    fastgate_base::hex::encode(Sha256::digest(bytes))
}

fn path(home: &Path, entry: &Entry) -> PathBuf {
    Area::Resources.path(home).join(entry.token.as_str())
}

pub(super) struct Intent<'a> {
    pub(super) entry: Entry,
    registered: bool,
    pub(super) parent: Claimed,
    pub(super) loaded: &'a Loaded,
}

impl<'a> Intent<'a> {
    pub(super) fn new(
        grant: &dyn ResourceGrant,
        loaded: &'a Loaded,
        name: &str,
    ) -> Result<Self, String> {
        let area = Area::Resources.path(grant.home());
        if let Written::DurabilityUnknown(_) =
            fastgate_store::entry_dir(&area).map_err(|why| why.cause)?
        {
            return Err("cannot make the recovery area durable".into());
        }
        let entry = grant
            .owner("command/1")?
            .intent(name, loaded.container_memory());
        let parent = Claimed::claim(&path(grant.home(), &entry))?;
        Ok(Self {
            registered: false,
            entry,
            parent,
            loaded,
        })
    }

    pub(super) fn register(
        mut self,
        grant: &dyn ResourceGrant,
        dir: &Claimed,
        env: &BTreeMap<String, String>,
        vars: &Bindings<'_>,
    ) -> Result<Entry, String> {
        lock(&self.parent)?
            .shared_with_child(|| ())
            .map_err(|_| "external cleanup needs an inheritable ownership lock")?;
        let plan = Plan::pin(self.loaded, &self.entry.name, dir, env, vars)?;
        let bytes = serde_json::to_vec(&plan).map_err(|_| "cannot encode stop plan")?;
        if bytes.len() > MAX {
            return Err("resource stop plan is too large".into());
        }
        use std::io::Write;
        let mut record = self.parent.new_file(RECORD)?;
        record
            .write_all(&bytes)
            .and_then(|()| record.sync_all())
            .and_then(|()| atomic::flush_dir(self.parent.path()))
            .and_then(|()| atomic::flush_dir(&Area::Resources.path(grant.home())))
            .map_err(|_| "cannot persist the stop plan")?;
        self.entry.stop = Some((self.parent.identity(), digest(&bytes)));
        let key = self.entry.encode()?;
        // A journal error may mean an interrupted acknowledgment.
        self.registered = true;
        grant.change(None, Some(&key))?;
        Ok(self.entry.clone())
    }
}

impl Drop for Intent<'_> {
    fn drop(&mut self) {
        if !self.registered
            && Claimed::reopen_claim(self.parent.path(), self.parent.identity()).is_ok()
        {
            let _ = std::fs::remove_dir_all(self.parent.path());
        }
    }
}

fn lock(parent: &Claimed) -> Result<FileLock, String> {
    let dir = Dir::open_unlinked(parent.path()).map_err(|_| "resource folder changed")?;
    let id = dir.id().map_err(|_| "cannot verify cleanup lock")?;
    if (id.device, id.inode) != parent.identity() {
        return Err("resource owner directory changed".into());
    }
    let file = flock::folder_lock_file(dir).map_err(|_| "cannot lock resource")?;
    FileLock::try_exclusive(file).map_err(|_| "resource cleanup is already running".into())
}

pub fn recover_resource(home: &Path, entry: &Entry, journal: &dyn Journal) -> Result<(), String> {
    let capture = Session::new().map_err(|_| "cannot supervise stop")?;
    retire(home, entry, journal, &capture)
}

pub(super) fn retire(
    home: &Path,
    entry: &Entry,
    journal: &dyn Journal,
    capture: &Session,
) -> Result<(), String> {
    let (id, expected) = entry.stop.as_ref().ok_or("missing stop receipt")?;
    let parent = Claimed::reopen_claim(&path(home, entry), *id)?;
    let guard = lock(&parent)?;
    let bytes = parent
        .read_bounded(RECORD, MAX)?
        .ok_or("missing private stop plan")?;
    if digest(&bytes) != *expected {
        return Err("resource stop plan changed".into());
    }
    let plan: Plan = serde_json::from_slice(&bytes).map_err(|_| "invalid stop record")?;
    let until = Instant::now() + Duration::from_secs(60);
    let mut failed = false;
    for cmd in plan.commands(&parent) {
        let cmd = cmd?;
        let left = until
            .checked_duration_since(Instant::now())
            .ok_or("resource stop timed out")?;
        let out = guard
            .shared_with_child(|| capture.run(&cmd, left, 64 * 1024))
            .map_err(|_| "cannot keep the resource lock through cleanup")?;
        if !out.is_ok_and(|result| result.code == Some(0)) {
            failed = true;
        }
    }
    if failed {
        return Err(
            "resource stop failed. Check ownership and retry with fastgate resources gc".into(),
        );
    }
    Claimed::reopen_claim(parent.path(), *id)?;
    journal.change(Some(&entry.encode()?), None)?;
    std::fs::remove_dir_all(parent.path())
        .map_err(|_| "cannot remove private resource files".into())
}
