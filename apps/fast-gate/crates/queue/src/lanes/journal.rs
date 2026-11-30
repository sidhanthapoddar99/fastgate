//! Write-ahead ownership inside one provisioned lane's control directory. All writes, recovery
//! and filesystem probes run outside account admission. A failed flush stops this controller.

use super::RootIdentity;
use crate::model::{Registration, RunId};
use fast_gate_home::atomic::{self, Written};
use rustix::fd::AsRawFd;
use rustix::fs::{self, FileType, FlockOperation, Mode, OFlags, ResolveFlags};
use rustix::io::Errno;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

mod liveness;
mod startup;
pub(super) use startup::{enroll_scope, try_lock};
mod recovery;
#[cfg(test)]
mod tests;

const RECORD: &str = "ownership.json";
const STAGE_INVENTORY: &str = "stage-inventory.json";
const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Owner {
    pub epoch: RunId,
    pub generation: u64,
    pub writer: Registration,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Object {
    pub nonce: RunId,
    pub parent: PathBuf,
    pub parent_identity: RootIdentity,
    pub name: String,
    pub kind: Kind,
    pub bound: Option<RootIdentity>,
    pub provider: Option<u64>,
    pub temporary_name: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StageInventory {
    claim: RunId,
    children: BTreeMap<PathBuf, Child>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Child {
    pub previous: Option<RootIdentity>,
    pub create: Option<ChildClaim>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChildClaim {
    pub name: PathBuf,
    pub identity: Option<RootIdentity>,
}

/// A nonce comes from the kernel rather than a predictable PID or generation sequence.
pub(super) fn fresh_nonce() -> io::Result<RunId> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    RunId::new(&format!("{:032x}", u128::from_be_bytes(bytes))).map_err(io::Error::other)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Kind {
    Stage,
    Mount { label: String },
    MountPending { label: String },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    boot: String,
    project: String,
    slot: u16,
    control: RootIdentity,
    owner: Option<Owner>,
    source: Option<super::SourceIntent>,
    claims: BTreeMap<String, Object>,
    readers: BTreeSet<Registration>,
    scopes: Vec<liveness::ScopePin>,
}

/// An exclusive controller handle for the queue-funded lane. Opening never creates a lane or
/// adopts a directory. The caller supplies the control root identity from the funded envelope.
pub struct LaneJournal {
    root: LockedRoot,
    record: Record,
    fenced: bool,
}

pub(super) struct LockedRoot(File);

impl LockedRoot {
    fn take(root: File) -> io::Result<Self> {
        fs::flock(&root, FlockOperation::NonBlockingLockExclusive)?;
        Ok(Self(root))
    }
}

impl Drop for LockedRoot {
    fn drop(&mut self) {
        // A concurrent fork can briefly hold a CLOEXEC alias of the same file description.
        let _ = fs::flock(&self.0, FlockOperation::Unlock);
    }
}

impl LaneJournal {
    pub fn open(path: &Path, expected: RootIdentity, lane: &super::LaneId) -> io::Result<Self> {
        let root = open_parent(path)?;
        if RootIdentity::durable(&root)? != expected {
            return Err(Errno::STALE.into());
        }
        Self::load(LockedRoot::take(root)?, expected, lane)
    }

    fn load(root: LockedRoot, expected: RootIdentity, lane: &super::LaneId) -> io::Result<Self> {
        let boot = crate::store::boot_id().map_err(io::Error::other)?;
        let project = lane.project().to_string();
        let slot = lane.slot();
        let record = read(&root.0, RECORD)?.unwrap_or_else(|| Record {
            version: 3,
            boot: boot.into(),
            project: project.clone(),
            slot,
            control: expected,
            owner: None,
            source: None,
            claims: BTreeMap::new(),
            readers: BTreeSet::new(),
            scopes: Vec::new(),
        });
        if record.version != 3
            || record.boot != boot
            || record.project != project
            || record.slot != slot
            || record.control != expected
        {
            return Err(Errno::STALE.into());
        }
        Ok(Self {
            root,
            record,
            fenced: false,
        })
    }

    pub(crate) fn recover_shared_output(
        root: rustix::fd::OwnedFd,
        payload: &Path,
        expected: RootIdentity,
        writer: &Registration,
    ) -> io::Result<()> {
        let root = File::from(root);
        if RootIdentity::durable(&root)? != expected {
            return Err(Errno::STALE.into());
        }
        let root = LockedRoot::take(root)?;
        let Some(record) = read::<Record>(&root.0, RECORD)? else {
            return Ok(());
        };
        let boot = crate::store::boot_id().map_err(io::Error::other)?;
        if record.version != 3
            || record.boot != boot
            || record.control != expected
            || record
                .owner
                .as_ref()
                .is_some_and(|owner| &owner.writer != writer)
            || !output_mount_parents(&record, payload)?
        {
            return Err(Errno::STALE.into());
        }
        Self {
            root,
            record,
            fenced: false,
        }
        .recover()
    }

    pub(in crate::lanes) fn owns_output(
        &self,
        control: RootIdentity,
        writer: &Registration,
    ) -> bool {
        self.record.control == control && self.active().is_some_and(|owner| &owner.writer == writer)
    }

    pub(super) fn active(&self) -> Option<&Owner> {
        self.record.owner.as_ref()
    }

    /// Reconcile after acquiring the controller lock and checking the lane's own launch pins.
    /// Use this before opening the slot for a new controller epoch.
    pub fn recover(&mut self) -> io::Result<()> {
        let Some(owner) = self.active().cloned() else {
            return Ok(());
        };
        self.check_scopes(None)?;
        if !self.record.readers.is_empty() || !self.record.scopes.is_empty() {
            self.change(|record| {
                record.readers.clear();
                record.scopes.clear();
                Ok(())
            })?;
        }
        self.recover_objects(&owner)
    }

    pub(super) fn locked_root(&self) -> &LockedRoot {
        &self.root
    }

    fn recover_objects(&mut self, owner: &Owner) -> io::Result<()> {
        self.check(owner)?;
        let mut ids: Vec<_> = self.record.claims.keys().cloned().collect();
        // A source mount may keep a reference to the stage. Retire providers first.
        ids.sort_by_key(|id| id == "stage");
        for id in ids {
            let object = self.object(owner, &id)?;
            let inventory = self.stage_inventory(object)?;
            recovery::object(self.locked_root(), object, &inventory)?;
            self.removed(owner, &id)?;
        }
        self.finish(owner)
    }

    fn stage_inventory(&self, object: &Object) -> io::Result<BTreeMap<PathBuf, Child>> {
        if object.kind != Kind::Stage {
            return Ok(BTreeMap::new());
        }
        let inventory = read::<StageInventory>(&self.root.0, STAGE_INVENTORY)?;
        let children = inventory
            .filter(|stored| stored.claim == object.nonce)
            .map(|stored| stored.children)
            .unwrap_or_default();
        check_birth_times(&children)?;
        Ok(children)
    }

    pub(super) fn begin(&mut self, previous: Option<&Owner>, owner: Owner) -> io::Result<()> {
        if self.active() != previous || !self.record.readers.is_empty() {
            return Err(Errno::STALE.into());
        }
        self.check_scopes(None)?;
        self.change(|record| {
            record.owner = Some(owner);
            record.source = None;
            record.scopes.clear();
            Ok(())
        })
    }

    pub(super) fn expect_source(
        &mut self,
        owner: &Owner,
        source: super::SourceIntent,
    ) -> io::Result<()> {
        self.check(owner)?;
        self.change(|record| {
            if record.source.is_some() {
                return Err(Errno::EXIST.into());
            }
            record.source = Some(source);
            Ok(())
        })
    }

    pub(super) fn reader(
        &mut self,
        owner: &Owner,
        reader: &Registration,
        active: bool,
    ) -> io::Result<()> {
        self.check(owner)?;
        if !active {
            self.check_scopes(Some(reader))?;
        }
        self.change(|record| {
            let changed = if active {
                record.readers.insert(reader.clone())
            } else {
                record.readers.remove(reader)
            };
            if !changed {
                return Err(Errno::STALE.into());
            }
            if !active {
                record.scopes.retain(|scope| &scope.registration != reader);
            }
            Ok(())
        })
    }

    pub(super) fn reserve(
        &mut self,
        owner: &Owner,
        claims: impl IntoIterator<Item = (String, Object)>,
    ) -> io::Result<()> {
        self.check(owner)?;
        self.change(|record| {
            for (id, object) in claims {
                object.validate()?;
                object.open_parent()?;
                if object.bound.is_some()
                    || object.provider.is_some()
                    || matches!(&object.kind, Kind::MountPending { .. })
                    || record.claims.contains_key(&id)
                {
                    return Err(Errno::EXIST.into());
                }
                record.claims.insert(id, object);
            }
            Ok(())
        })
    }

    pub(super) fn object(&self, owner: &Owner, id: &str) -> io::Result<&Object> {
        self.check(owner)?;
        self.record
            .claims
            .get(id)
            .ok_or_else(|| Errno::STALE.into())
    }

    pub(super) fn bind(
        &mut self,
        owner: &Owner,
        id: &str,
        identity: RootIdentity,
    ) -> io::Result<()> {
        self.check(owner)?;
        identity.require_birth()?;

        self.change(|record| {
            let object = record.claims.get_mut(id).ok_or(Errno::STALE)?;
            if object.bound.is_some_and(|known| known != identity) {
                return Err(Errno::STALE.into());
            }
            object.bound = Some(identity);
            Ok(())
        })
    }

    pub(super) fn removed(&mut self, owner: &Owner, id: &str) -> io::Result<()> {
        self.check(owner)?;
        self.change(|record| {
            record.claims.remove(id).ok_or(Errno::STALE)?;
            Ok(())
        })
    }

    pub(super) fn mount_pending(&mut self, owner: &Owner, id: &str) -> io::Result<()> {
        self.check(owner)?;
        self.change(|record| {
            let object = record.claims.get_mut(id).ok_or(Errno::STALE)?;
            let Kind::Mount { label } = &object.kind else {
                return Err(Errno::STALE.into());
            };
            object.kind = Kind::MountPending {
                label: label.clone(),
            };
            object.validate()
        })
    }

    pub(super) fn publish(
        &mut self,
        owner: &Owner,
        id: &str,
        provider: RootIdentity,
    ) -> io::Result<()> {
        self.check(owner)?;
        self.change(|record| {
            let object = record.claims.get_mut(id).ok_or(Errno::STALE)?;
            object.validate()?;
            let Kind::MountPending { label } = &object.kind else {
                return Err(Errno::STALE.into());
            };
            object.kind = Kind::Mount {
                label: label.clone(),
            };
            object.provider = Some(provider.mount);
            Ok(())
        })
    }

    pub(super) fn stage(
        &mut self,
        owner: &Owner,
        children: BTreeMap<PathBuf, Child>,
    ) -> io::Result<()> {
        self.check(owner)?;
        check_birth_times(&children)?;

        let stage = self.object(owner, "stage")?;
        if stage.kind != Kind::Stage || stage.bound.is_none() || stage.temporary_name.is_some() {
            return Err(Errno::STALE.into());
        }
        // The generation and mount records never rewrite the retained staging inventory.
        let inventory = StageInventory {
            claim: stage.nonce.clone(),
            children,
        };
        self.persist(STAGE_INVENTORY, &inventory)
    }

    pub(super) fn rename_stage(&mut self, owner: &Owner, name: &str) -> io::Result<()> {
        self.check(owner)?;
        self.change(|record| {
            let stage = record
                .claims
                .get_mut("stage")
                .filter(|thing| thing.kind == Kind::Stage && thing.bound.is_some())
                .ok_or(Errno::STALE)?;
            if stage
                .temporary_name
                .as_deref()
                .is_some_and(|alias| alias != name)
            {
                return Err(Errno::STALE.into());
            }
            stage.temporary_name = Some(name.into());
            stage.validate()
        })
    }

    pub(super) fn finish(&mut self, owner: &Owner) -> io::Result<()> {
        self.check(owner)?;
        if !self.record.claims.is_empty() || !self.record.readers.is_empty() {
            return Err(Errno::BUSY.into());
        }
        self.check_scopes(None)?;
        self.change(|record| {
            record.owner = None;
            record.source = None;
            record.scopes.clear();
            Ok(())
        })
    }

    fn pin_scope(&mut self, owner: &Owner, pin: liveness::ScopePin) -> io::Result<()> {
        self.check(owner)?;
        let registration = &pin.registration;
        if &owner.writer != registration && !self.record.readers.contains(registration) {
            return Err(Errno::STALE.into());
        }
        if self
            .record
            .scopes
            .iter()
            .any(|scope| &scope.registration == registration)
        {
            return Err(Errno::BUSY.into());
        }
        self.change(|record| {
            record.scopes.push(pin);
            Ok(())
        })
    }

    pub(super) fn check_scopes(&self, registration: Option<&Registration>) -> io::Result<()> {
        for pin in self
            .record
            .scopes
            .iter()
            .filter(|scope| registration.is_none_or(|r| r == &scope.registration))
        {
            pin.require_retired()?;
        }
        Ok(())
    }

    fn check(&self, owner: &Owner) -> io::Result<()> {
        if self.fenced || self.active() != Some(owner) {
            return Err(Errno::STALE.into());
        }
        Ok(())
    }

    fn change(&mut self, update: impl FnOnce(&mut Record) -> io::Result<()>) -> io::Result<()> {
        if self.fenced {
            return Err(Errno::STALE.into());
        }
        let mut candidate = self.record.clone();
        update(&mut candidate)?;
        self.persist(RECORD, &candidate)?;
        self.record = candidate;
        Ok(())
    }

    fn persist(&mut self, name: &str, value: &impl Serialize) -> io::Result<()> {
        let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Errno::FBIG.into());
        }
        let path = PathBuf::from(format!("/proc/self/fd/{}", self.root.0.as_raw_fd())).join(name);
        match atomic::write(&path, &bytes) {
            Ok(Written::Durable) => {}
            Ok(Written::DurabilityUnknown(error)) => {
                self.fenced = true;
                return Err(error);
            }
            Err(error) => {
                self.fenced = true;
                return Err(io::Error::other(error));
            }
        }
        Ok(())
    }
}

fn output_mount_parents(record: &Record, payload: &Path) -> io::Result<bool> {
    for claim in record
        .claims
        .values()
        .filter(|claim| claim.parent != payload)
    {
        if !matches!(claim.kind, Kind::Mount { .. } | Kind::MountPending { .. }) {
            return Ok(false);
        }
        let root = fast_gate_process::sandbox::ViewRoot::claim()?;
        if claim.parent != root.path() || claim.parent_identity != RootIdentity::durable(&root)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn check_birth_times(children: &BTreeMap<PathBuf, Child>) -> io::Result<()> {
    for child in children.values() {
        for expected in [
            child.previous,
            child.create.as_ref().and_then(|claim| claim.identity),
        ]
        .into_iter()
        .flatten()
        {
            expected.require_birth()?;
        }
    }
    Ok(())
}

impl Object {
    pub(super) fn open_parent(&self) -> io::Result<File> {
        let parent = open_parent(&self.parent)?;
        let stat = fs::fstat(&parent)?;
        if RootIdentity::durable(&parent)? != self.parent_identity
            || stat.st_uid != rustix::process::geteuid().as_raw()
            || stat.st_mode & 0o022 != 0
        {
            return Err(Errno::STALE.into());
        }
        Ok(parent)
    }

    fn validate(&self) -> io::Result<()> {
        self.parent_identity.require_birth()?;
        if let Some(bound) = self.bound {
            bound.require_birth()?;
        }
        valid_name(&self.name)?;
        if let Some(alias) = &self.temporary_name {
            valid_name(alias)?;
        }
        if let Kind::MountPending { label } = &self.kind {
            let nonce = self.nonce.as_str();
            if nonce.len() != 32
                || !nonce
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
                || self.name != format!(".source-{nonce}")
                || *label != format!("fast-gate-source-{nonce}")
                || self.bound.is_none()
                || self.provider.is_some()
                || self.temporary_name.is_some()
            {
                return Err(Errno::STALE.into());
            }
        }
        Ok(())
    }
}

fn valid_name(name: &str) -> io::Result<()> {
    let mut parts = Path::new(name).components();
    if !matches!(parts.next(), Some(Component::Normal(part)) if part == name)
        || parts.next().is_some()
    {
        return Err(Errno::INVAL.into());
    }
    Ok(())
}

fn read<T: DeserializeOwned>(root: &File, name: &str) -> io::Result<Option<T>> {
    let fd = match fs::openat2(
        root,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        super::fs::WITHIN,
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let stat = fs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1 {
        return Err(Errno::STALE.into());
    }
    let mut bytes = Vec::new();
    File::from(fd).take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Errno::FBIG.into());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(io::Error::other)
}

pub(super) fn open_parent(path: &Path) -> io::Result<File> {
    let normalized: PathBuf = path.components().collect();
    if !path.is_absolute()
        || normalized.as_os_str() != path.as_os_str()
        || path.components().any(|part| part == Component::ParentDir)
    {
        return Err(Errno::INVAL.into());
    }
    let fd = fs::openat2(
        fs::CWD,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?;
    Ok(File::from(fd))
}
