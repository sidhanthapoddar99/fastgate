//! A detached service outlives a killed worker. The queue keeps a receipt
//! until the pinned cleanup commands have proved retirement.
mod copy;
mod execute;
mod plan;
use super::{ResourceGrant, fault::ResourceFault};
use crate::machine::WorkCheck;
pub use copy::{ends_with_its_service, forget_copy};
use execute::{execute, sealed};
use fastgate_base::fs::erase;
use fastgate_base::fs::{
    atomic,
    claimed::Claimed,
    dir::Dir,
    flock::{self, FileLock},
};
use fastgate_exec::process::capture::Session;
use fastgate_resources::{Entry, Journal, Phase, Stop};
use fastgate_store::Area;
use fastgate_workspace::config::{Loaded, keys::resource::Bindings};
use plan::Plan;
pub use plan::check_programs;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const MAX: usize = 1024 * 1024;
const RECORD: &str = "stop.json";
/// Marks a resource that published a secret, whose value no record may hold.
const SECRET: &str = "secret-published";
const LOST: &str = "its folder in the fastgate home is gone, and with it the commands that end it. \
End it yourself, then run `fastgate resources gc`";
pub(super) const WITHHELD: &str = "what the command printed is not shown, because it may hold a secret that \
this resource published. Run the command yourself to read it";

fn digest(bytes: &[u8]) -> String {
    fastgate_base::hex::encode(Sha256::digest(bytes))
}

pub(super) fn path(home: &Path, entry: &Entry) -> PathBuf {
    Area::Resources.path(home).join(entry.token.as_str())
}

/// Records that `entry` published a secret, before anything else learns it.
pub(super) fn published_secret(home: &Path, entry: &Entry) -> Result<(), String> {
    let stop = entry.stop.as_ref().ok_or("missing stop receipt")?;
    Claimed::reopen_claim(&path(home, entry), stop.folder)?.write_once(SECRET, b"")
}

/// Whether the resource in `parent` published a secret, or its run was killed before it could
/// record that.
pub(super) fn may_have_published(parent: &Claimed) -> Result<bool, String> {
    published_or_pending(parent, pending_output)
}

fn published_or_pending(
    parent: &Claimed,
    pending: impl FnOnce(&Claimed) -> Result<bool, String>,
) -> Result<bool, String> {
    // The producer publishes the permanent marker before removing its
    // pending output. Read in the opposite order to cover that handoff.
    Ok(pending(parent)? || parent.read_bounded(SECRET, 1)?.is_some())
}

fn pending_output(parent: &Claimed) -> Result<bool, String> {
    let unread = |why: std::io::Error| format!("cannot read the resource's data folder: {why}");
    let files = match std::fs::read_dir(parent.path().join("data")) {
        Ok(files) => files,
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(why) => return Err(unread(why)),
    };
    for file in files {
        let name = file.map_err(unread)?.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(super::worker::OUTPUT) || name == super::service::COPIES {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) struct Intent<'a> {
    pub(super) entry: Entry,
    registered: bool,
    parent: Claimed,
    pub(super) data: Claimed,
    grant: &'a dyn ResourceGrant,
    journal: &'a dyn Journal,
    pub(super) loaded: &'a Loaded,
    /// The definition's name, which a service's receipt does not show.
    name: String,
}

fn ensure_area(
    home: &Path,
    flush: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<(), String> {
    let area = Area::Resources.path(home);
    let _ = fastgate_store::entry_dir(&area).map_err(|why| why.cause)?;
    // Even a visible directory can have an unflushed parent if a
    // concurrent creator paused just after mkdir.
    flush(home).map_err(|_| "cannot make the recovery area durable")?;
    Ok(())
}

impl<'a> Intent<'a> {
    pub(super) fn new(
        grant: &'a dyn ResourceGrant,
        loaded: &'a Loaded,
        name: &str,
        order: usize,
        warm: Option<&super::warm::Locked<'_>>,
    ) -> Result<Self, String> {
        let mut entry = grant
            .owner("command/1")?
            .intent(loaded.shown(name), loaded.resource_memory(name));
        if let Some(warm) = warm {
            entry.pin = Some(warm.pin.clone());
        }
        Self::claim(grant, (loaded, name), entry, order, grant, warm)
    }

    pub(super) fn service(
        grant: &'a dyn ResourceGrant,
        loaded: &'a Loaded,
        name: &str,
        entry: Entry,
        journal: &'a dyn Journal,
    ) -> Result<Self, String> {
        Self::claim(grant, (loaded, name), entry, 0, journal, None)
    }

    fn claim(
        grant: &'a dyn ResourceGrant,
        (loaded, name): (&'a Loaded, &str),
        mut entry: Entry,
        order: usize,
        journal: &'a dyn Journal,
        warm: Option<&super::warm::Locked<'_>>,
    ) -> Result<Self, String> {
        if !erase::CLAIMED_TREE {
            return Err("external cleanup requires mount-safe private directories".into());
        }
        ensure_area(grant.home(), atomic::flush_dir)?;
        let parent = Claimed::claim(&path(grant.home(), &entry))?;
        let data = parent.claim_child("data")?;
        entry.stop = Some(Stop {
            folder: parent.identity(),
            data: data.identity(),
            order,
            runner_memory: grant.runner_memory()?,
            cleanup_scope: None,
            retried: false,
            phase: Phase::Staging,
        });
        let key = entry.encode()?;
        let issued = match warm {
            Some(warm) => warm.guard.pin(&key),
            None => journal.change(None, Some(&key)),
        };
        if let Err(why) = issued {
            // Nothing was started. A landed staging receipt can also
            // finish the absence check after an uncertain write.
            let _ = erase::claimed(parent.path(), parent.identity());
            return Err(why);
        }
        Ok(Self {
            grant,
            journal,
            data,
            registered: false,
            entry,
            parent,
            loaded,
            name: name.to_owned(),
        })
    }

    pub(super) fn register(
        mut self,
        preparing_scope: Option<String>,
        dir: &Claimed,
        env: &BTreeMap<String, String>,
        vars: &Bindings<'_>,
    ) -> Result<Entry, String> {
        let plan = Plan::pin(
            self.loaded,
            self.grant.home(),
            &self.name,
            dir,
            env,
            vars,
            (&self.parent, self.entry.kept.is_some()),
        )?;
        if let Some(pin) = &self.entry.pin {
            // A prepared folder that is gone or was replaced fails here, before the service counts
            // as ready.
            pin.prepared_folder(&Area::Resources.path(self.grant.home()))?;
        }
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
            .and_then(|()| atomic::flush_dir(&Area::Resources.path(self.grant.home())))
            .map_err(|_| "cannot persist the stop plan")?;
        let previous = self.entry.encode()?;
        let stop = self.entry.stop.as_mut().ok_or("missing receipt")?;
        stop.cleanup_scope = preparing_scope;
        stop.phase = Phase::Ready {
            digest: digest(&bytes),
        };
        let key = self.entry.encode()?;
        // A journal error may mean an interrupted acknowledgment.
        self.registered = true;
        self.journal.change(Some(&previous), Some(&key))?;
        Ok(self.entry.clone())
    }
}

impl Drop for Intent<'_> {
    fn drop(&mut self) {
        if !self.registered
            && let Ok(key) = self.entry.encode()
            && erase::claimed(self.parent.path(), self.parent.identity()).is_ok()
        {
            let _ = self.journal.change(Some(&key), None);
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

pub fn recover_resource(
    home: &Path,
    entry: &Entry,
    journal: &dyn Journal,
    automatic: bool,
    capture: &Session,
    check: impl Fn(String) -> WorkCheck,
) -> Result<bool, ResourceFault> {
    // A stop can succeed and still report that the service lost a process.
    // Only the original, complete stop can vouch for earlier borrowers.
    let fresh = entry.pin.is_some()
        && entry.stop.as_ref().is_some_and(|s| {
            matches!(s.phase, Phase::Ready { .. }) && !s.retried && s.cleanup_scope.is_none()
        });
    if automatic
        && entry
            .stop
            .as_ref()
            .is_some_and(|s| s.retried && matches!(s.phase, Phase::Ready { .. }))
    {
        return Err(
            "automatic retry exhausted. Verify ownership and use fastgate resources gc".into(),
        );
    }
    if let Some(stop) = &entry.stop
        && matches!(stop.phase, Phase::Ready { .. })
    {
        capture.cap_recovery(stop.recovery_memory(entry.kept.is_some()))?;
    }
    close(
        home,
        entry,
        journal,
        None,
        capture,
        Some(automatic),
        |key| Ok(check(key)),
    )
    .map(|killed| fresh && killed.is_none())
}

/// Whether the folder of `entry` is gone, as after somebody deleted the fastgate home. Its commands
/// were in there, so nobody can end it any more.
pub fn is_lost(home: &Path, entry: &Entry) -> Result<bool, String> {
    let there = path(home, entry).try_exists();
    Ok(!there.map_err(|_| "cannot inspect cleanup folder")?)
}

/// Ends the service `entry` with the `capture` and the `check` of a run that starts its next
/// version. The run's own grant pays, because it may have no room for another one below it.
pub fn end_inside(
    home: &Path,
    entry: &Entry,
    journal: &dyn Journal,
    (capture, check): (&Session, &WorkCheck),
) -> Result<(), ResourceFault> {
    let ended = close(home, entry, journal, None, capture, Some(false), |_| {
        Ok(check.clone())
    });
    ended.map(drop)
}

/// Gives back `entry`, and says whether its service was killed for memory.
pub(super) fn retire(
    grant: &dyn ResourceGrant,
    entry: &Entry,
    capture: &Session,
) -> Result<Option<ResourceFault>, ResourceFault> {
    close(
        grant.home(),
        entry,
        grant,
        Some(grant),
        capture,
        None,
        |_| grant.stop_check(),
    )
}

pub(super) fn close(
    home: &Path,
    entry: &Entry,
    journal: &dyn Journal,
    grant: Option<&dyn ResourceGrant>,
    capture: &Session,
    recovery: Option<bool>,
    check: impl FnOnce(String) -> Result<WorkCheck, String>,
) -> Result<Option<ResourceFault>, ResourceFault> {
    let stop = entry.stop.as_ref().ok_or("missing stop receipt")?;
    let path = path(home, entry);
    let key = entry.encode()?;
    if !matches!(stop.phase, Phase::Ready { .. })
        && !path
            .try_exists()
            .map_err(|_| "cannot inspect cleanup folder")?
    {
        journal.change(Some(&key), None)?;
        return Ok(None);
    }
    if is_lost(home, entry)? {
        return Err(LOST.into());
    }
    let parent = Claimed::reopen_claim(&path, stop.folder)?;
    let _guard = lock(&parent)?;
    let mut current = key;
    let mut killed = None;
    if let Phase::Ready { digest } = &stop.phase {
        let mut done = entry.clone();
        let retry = match &mut done.kept {
            Some(kept) => {
                kept.proof = None;
                kept.releasing
            }
            None => true,
        };
        let next = done.stop.as_mut().ok_or("missing receipt")?;
        // An ordinary stop remains inside the worker's already recorded
        // queue tree. Only a separate collector needs a new slice claim.
        if recovery.is_some() {
            next.cleanup_scope = Some(capture.recovery_scope()?);
        }
        let now = done.encode()?;
        // Register the new scope before any helper can run. A stale
        // collector must fail even if it obtained the directory lock.
        journal.change(Some(&current), Some(&now))?;
        current = now;
        let generation = entry
            .pin
            .as_ref()
            .map(|pin| pin.prepared_folder(&Area::Resources.path(home)))
            .transpose()?;
        let stopped = execute(
            &parent,
            (&entry.name, digest),
            generation.as_ref(),
            grant,
            capture,
            &*check(current.clone())?,
        );
        let why = match stopped {
            Ok(kill) => {
                killed = kill;
                None
            }
            Err(why) => Some(why),
        };
        if let Some(why) = why {
            // A killed collector leaves a scope to drain, not a completed
            // attempt. Only a reported failure consumes the automatic retry.
            if let Some(kept) = done.kept.as_mut() {
                kept.releasing = true;
            }
            if retry && recovery == Some(true) {
                done.stop.as_mut().ok_or("missing receipt")?.retried = true;
            }
            let failed = done.encode()?;
            if failed != current {
                journal.change(Some(&current), Some(&failed))?;
            }
            // The run that published a secret hides it. A later one cannot know what to hide.
            if recovery.is_some()
                && (may_have_published(&parent)?
                    || generation
                        .as_ref()
                        .map(may_have_published)
                        .transpose()?
                        .unwrap_or(false))
            {
                return Err(why.withheld(WITHHELD));
            }
            return Err(why);
        }
        let completed = done.stop.as_mut().ok_or("missing receipt")?;
        completed.phase = Phase::Stopped;
        completed.cleanup_scope = None;
        let stopped = done.encode()?;
        journal.change(Some(&current), Some(&stopped))?;
        current = stopped;
    }
    let data = parent.path().join("data");
    if data
        .try_exists()
        .map_err(|_| "cannot verify resource data folder")?
    {
        Claimed::reopen_claim(&data, stop.data)?;
    }
    if let Some(pin) = &entry.pin {
        pin.returned(&Area::Resources.path(home))?;
    }
    erase::claimed(parent.path(), stop.folder)
        .map_err(|_| "cannot clear private resource files without crossing a mount")?;
    journal.change(Some(&current), None)?;
    Ok(killed)
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
