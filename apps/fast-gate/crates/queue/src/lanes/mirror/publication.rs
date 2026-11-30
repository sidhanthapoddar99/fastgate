//! A kernel-mounted source view over a sealed snapshot. All mounts and checks run outside
//! the account-wide admission lock, against a caller-funded grant and an owned mount parent.

mod filesystem;
mod freeze;
mod mount;

use super::{Contents, Mirror};
use crate::lanes::fs::{RootIdentity, entry};
use crate::lanes::{Generation, LanePins};
use crate::model::Registration;
use freeze::FrozenTree;
use mount::{Mount, read_only_identity};
use rustix::fd::AsFd;
use rustix::io::Errno;
use std::io;
use std::num::NonZeroU64;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// An enforced read-only publication of a verified mirror generation.
#[must_use = "the source provider must stay live through the generation's consumers"]
pub struct PublishedSource {
    mount: Option<Mount>,
    generation: Generation,
    manifest: [u8; 32],
    policy: [u8; 32],
    logical_root: PathBuf,
    paths: Arc<[PathBuf]>,
}

impl Mirror {
    /// Freeze the exact prepared view outside the admission lock. The caller supplies an owned
    /// mount parent within its resource grant. The byte limit bounds frozen regular file data.
    /// The coordinator must also fund the staging tree, metadata and kernel page-cache growth.
    pub fn publish(
        &self,
        pins: &LanePins,
        owner: (&Generation, &Registration),
        mount_parent: &Path,
        logical_root: &Path,
        policy: [u8; 32],
        frozen_bytes: NonZeroU64,
    ) -> io::Result<PublishedSource> {
        let (generation, registration) = owner;
        if !pins.can_publish_source(generation, registration) {
            return Err(Errno::STALE.into());
        }
        validate_logical_root(logical_root)?;
        let manifest = self.verify(generation)?;
        let Contents::Prepared(_, _, inventory) = &self.contents else {
            return Err(Errno::STALE.into());
        };
        let freeze = FrozenTree::capture(&self.root.fd, manifest, inventory, frozen_bytes.get())?;
        self.root.verify_name()?;
        let source = filesystem::ReadOnlySource::new(freeze)?;
        let mount = Mount::publish(source, mount_parent)?;
        Ok(PublishedSource {
            mount: Some(mount),
            generation: generation.clone(),
            manifest: manifest.digest(),
            policy,
            logical_root: logical_root.to_path_buf(),
            paths: manifest.entries.keys().cloned().collect(),
        })
    }
}

impl PublishedSource {
    /// Borrow both the read-only provider and its live generation pin. Keep this scope through
    /// the launcher's verified retirement, including any cache-hit recheck it has registered.
    pub fn claim<'a>(
        &'a self,
        pins: &'a LanePins,
        registration: &Registration,
    ) -> io::Result<SourceGrant<'a>> {
        self.claim_before(pins, registration, fast_gate_observe::probe::deadline(None))
    }

    pub fn claim_before<'a>(
        &'a self,
        pins: &'a LanePins,
        registration: &Registration,
        deadline: Instant,
    ) -> io::Result<SourceGrant<'a>> {
        if !pins.holds_source(&self.generation, registration) {
            return Err(Errno::STALE.into());
        }
        let mount = self.mount.as_ref().ok_or(Errno::STALE)?;
        mount.verify_name_before(deadline)?;
        Ok(SourceGrant {
            source: self,
            mount,
            registration: registration.clone(),
            _pins: pins,
        })
    }

    /// Unmount and wait for the provider after the pin has entered verified retirement. A
    /// busy or uncertain connection leaves the coordinator's charge in place.
    pub fn retire(&mut self, pins: &LanePins) -> io::Result<()> {
        if !pins.is_retiring(&self.generation) {
            // Keep the owner usable when the caller has not obtained retirement authority.
            return Err(Errno::BUSY.into());
        }
        self.mount.as_mut().ok_or(Errno::STALE)?.retire()?;
        self.mount = None;
        Ok(())
    }
}

/// Scoped access to one verified source generation. It carries no runtime execution receipt.
pub struct SourceGrant<'a> {
    source: &'a PublishedSource,
    mount: &'a Mount,
    registration: Registration,
    _pins: &'a LanePins,
}

impl SourceGrant<'_> {
    pub fn generation(&self) -> &Generation {
        &self.source.generation
    }

    pub fn registration(&self) -> &Registration {
        &self.registration
    }

    pub fn manifest_digest(&self) -> [u8; 32] {
        self.source.manifest
    }

    pub fn view_policy(&self) -> [u8; 32] {
        self.source.policy
    }

    pub fn provider_root(&self) -> RootIdentity {
        self.mount.identity()
    }

    /// Supply the source bind and private shared-memory parameters for one sandbox entry.
    /// The launcher mounts the source read-only and owns the shm setup and its verification.
    pub fn mount_request(&self, private_shm_bytes: NonZeroU64) -> io::Result<SourceMount<'_>> {
        self.mount_request_before(private_shm_bytes, fast_gate_observe::probe::deadline(None))
    }

    pub fn mount_request_before(
        &self,
        private_shm_bytes: NonZeroU64,
        deadline: Instant,
    ) -> io::Result<SourceMount<'_>> {
        self.mount.verify_name_before(deadline)?;
        Ok(SourceMount {
            provider: self.mount.path(),
            logical_root: &self.source.logical_root,
            private_shm_bytes,
        })
    }

    /// Recheck a descriptor opened at the logical root from inside the entered view. A bind
    /// mount gets its own mount ID. Its backing device and inode must still be this provider.
    /// Disallow nested mounts that could replace any file or directory in the frozen view.
    pub fn verify_entered(&self, root: impl AsFd) -> io::Result<EnteredSource<'_>> {
        self.verify_entered_before(root, fast_gate_observe::probe::deadline(None))
    }

    pub fn verify_entered_before(
        &self,
        root: impl AsFd,
        deadline: Instant,
    ) -> io::Result<EnteredSource<'_>> {
        let root = rustix::io::fcntl_dupfd_cloexec(root, 0)?;
        let expected = self.provider_root();
        let paths = Arc::clone(&self.source.paths);
        let actual = fast_gate_observe::probe::within(deadline, move || {
            check_projection(root, expected, &paths, deadline)
        })??;
        Ok(EnteredSource {
            identity: actual,
            grant: self,
        })
    }

    /// Authorize exec only after this registered grant has verified the descriptor the
    /// restricted helper opened from inside the entered namespace.
    pub fn authorize_launch(
        &self,
        launch: fast_gate_process::sandbox::launch::Pending,
        deadline: Instant,
    ) -> io::Result<SourceExecution<'_>> {
        let mut entered = None;
        let launch = launch.authorize(deadline, |root| {
            entered = Some(self.verify_entered_before(root, deadline)?);
            Ok(())
        })?;
        Ok(SourceExecution {
            entered: entered.ok_or(Errno::STALE)?,
            launch,
        })
    }
}

/// Live source proof from the protected launcher. Hold it until verified retirement.
pub struct SourceExecution<'a> {
    entered: EnteredSource<'a>,
    launch: fast_gate_process::sandbox::launch::Authorized,
}

impl SourceExecution<'_> {
    pub fn entered(&self) -> &EnteredSource<'_> {
        &self.entered
    }

    pub fn matches_context(
        &self,
        helper: &[u8; 32],
        environment: &std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
    ) -> bool {
        self.launch.matches(helper, environment)
    }
}

fn check_projection(
    root: impl AsFd,
    expected: RootIdentity,
    paths: &[PathBuf],
    deadline: Instant,
) -> io::Result<RootIdentity> {
    let actual = read_only_identity(&root)?;
    if (actual.device, actual.inode) != (expected.device, expected.inode) {
        return Err(Errno::STALE.into());
    }
    for path in paths {
        fast_gate_observe::probe::remaining(deadline)?;
        entry(&root, path.as_os_str())?;
    }
    Ok(actual)
}

/// The only mounts needed from the source provider in the launcher's single namespace entry.
pub struct SourceMount<'a> {
    provider: &'a Path,
    logical_root: &'a Path,
    private_shm_bytes: NonZeroU64,
}

impl SourceMount<'_> {
    pub fn provider(&self) -> &Path {
        self.provider
    }
    pub fn logical_root(&self) -> &Path {
        self.logical_root
    }
    pub fn private_shm_bytes(&self) -> NonZeroU64 {
        self.private_shm_bytes
    }
}

/// The physical root verified for this entry while the source grant is still held.
pub struct EnteredSource<'a> {
    identity: RootIdentity,
    grant: &'a SourceGrant<'a>,
}

impl EnteredSource<'_> {
    pub fn identity(&self) -> RootIdentity {
        self.identity
    }
    pub fn grant(&self) -> &SourceGrant<'_> {
        self.grant
    }
}

fn validate_logical_root(path: &Path) -> io::Result<()> {
    let normalized: PathBuf = path.components().collect();
    let shm = Path::new("/dev/shm");
    if !path.is_absolute()
        || path.components().any(|c| matches!(c, Component::ParentDir))
        || normalized.as_os_str() != path.as_os_str()
        || path.starts_with(shm)
        || shm.starts_with(path)
    {
        return Err(Errno::INVAL.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
