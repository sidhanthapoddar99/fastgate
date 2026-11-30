//! A kernel-mounted source view over a sealed snapshot. All mounts and checks run outside
//! the account-wide admission lock, against a caller-funded grant and an owned mount parent.

mod claims;
mod directory;
mod filesystem;
mod freeze;
mod launch;
mod mount;
mod projection;

pub(crate) use projection::without_submounts;
mod source_tree;

use super::{Contents, Mirror};
use crate::lanes::fs::{RootIdentity, entry};
use crate::lanes::{Generation, LanePins, SourceIntent};
use crate::model::Registration;
use claims::{Claims, Controller, same_controller};
pub use directory::DirectoryProjection;
use freeze::FrozenTree;
pub use launch::SourceExecution;
#[cfg(feature = "test-machine")]
pub use mount::NoexecCheckout;
pub(in crate::lanes) use mount::recover_mount;
use mount::{Bind, Mount, read_only_identity};
pub use mount::{MountIntent, PublicationStartupError};
use rustix::fd::AsFd;
use rustix::io::Errno;
use source_tree::SourceTree;
use std::io;
use std::num::NonZeroU64;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

mod delta;
pub use delta::{CacheSourceUse, CachedSource, SourceChange, SourceDelta};
/// An enforced read-only publication of a verified mirror generation.
#[must_use = "the source provider must stay live through the generation's consumers"]
pub struct PublishedSource {
    mount: Option<Mount>,
    generation: Generation,
    intent: SourceIntent,
    tree: Option<Arc<SourceTree>>,
    controller: Option<Controller>,
    directory_projection: DirectoryProjection,
}

impl Mirror {
    /// Freeze the exact prepared view outside the admission lock. The caller supplies an owned
    /// mount intent within its resource grant. The byte limit bounds frozen regular file data.
    /// The coordinator must also fund the staging tree, metadata and kernel page-cache growth.
    pub fn publish(
        &self,
        pins: &mut LanePins,
        owner: (&Generation, &Registration),
        mount_intent: &MountIntent,
        logical_root: &Path,
        policy: [u8; 32],
        frozen_bytes: NonZeroU64,
    ) -> io::Result<PublishedSource> {
        let (generation, registration) = owner;
        if !pins.can_publish_source(generation, registration) {
            return Err(Errno::STALE.into());
        }
        let source = self.freeze_for_cargo(pins, generation, frozen_bytes)?;
        PublishedSource::mount_expected(source, pins, owner, mount_intent, logical_root, policy)
    }

    fn freeze_for_cargo(
        &self,
        pins: &LanePins,
        generation: &Generation,
        frozen_bytes: NonZeroU64,
    ) -> io::Result<Arc<SourceTree>> {
        let tree = self.freeze_source(generation, frozen_bytes)?;
        let Contents::Prepared(_, manifest) = &self.contents else {
            return Err(Errno::STALE.into());
        };
        self.verify_freshness(pins, generation, manifest, |path| {
            tree.regular_mtime(path).ok_or(Errno::STALE)
        })?;
        Ok(tree)
    }

    fn freeze_source(
        &self,
        generation: &Generation,
        frozen_bytes: NonZeroU64,
    ) -> io::Result<Arc<SourceTree>> {
        let manifest = self.verify(generation)?;
        let freeze =
            FrozenTree::capture(&self.root.fd, manifest, &self.inventory, frozen_bytes.get())?;
        self.root.verify_name()?;
        Ok(Arc::new(SourceTree::from_frozen(freeze, manifest)?))
    }
}

impl PublishedSource {
    fn mount_expected(
        tree: Arc<SourceTree>,
        pins: &mut LanePins,
        owner: (&Generation, &Registration),
        mount_intent: &MountIntent,
        logical_root: &Path,
        policy: [u8; 32],
    ) -> io::Result<Self> {
        let (generation, registration) = owner;
        if !pins.expects_publication(
            generation,
            registration,
            tree.digest(),
            policy,
            logical_root,
        ) {
            return Err(Errno::STALE.into());
        }
        validate_logical_root(logical_root)?;
        let controller = pins.journal();
        let mut claims = Claims::lock(controller.as_ref(), generation)?;
        let key = mount_intent.label();
        mount_intent.verify_absent()?;
        claims.change(|journal, owner| {
            journal.reserve(owner, [(key.to_owned(), mount_intent.claim()?)])
        })?;
        if pins
            .start_publication(generation, registration, mount_intent)
            .is_err()
        {
            claims.change(|journal, owner| journal.removed(owner, key))?;
            return Err(Errno::STALE.into());
        }
        let intent = SourceIntent {
            manifest: tree.digest(),
            policy,
            logical_root: logical_root.to_path_buf(),
        };
        let result = Self::mount(
            tree,
            generation,
            mount_intent,
            logical_root,
            policy,
            |event| match event {
                Bind::Base(root) => claims.change(|journal, owner| journal.bind(owner, key, root)),
                Bind::Pending => claims.change(|journal, owner| journal.mount_pending(owner, key)),
                Bind::Provider(provider) => {
                    claims.publish(key, provider)?;
                    pins.bind_publication(generation, registration, &intent, mount_intent, provider)
                        .map_err(|_| Errno::STALE.into())
                }
            },
        );
        Self::finish_attempt(result, pins, generation, mount_intent, &mut claims)
    }

    fn finish_attempt(
        result: io::Result<Self>,
        pins: &mut LanePins,
        generation: &Generation,
        mount_intent: &MountIntent,
        claims: &mut Claims<'_>,
    ) -> io::Result<Self> {
        match result {
            Ok(mut publication) => {
                publication.controller = claims.retain_controller();
                Ok(publication)
            }
            Err(mut error) => {
                if let Some(recovery) = error
                    .get_mut()
                    .and_then(|cause| cause.downcast_mut::<PublicationStartupError>())
                {
                    recovery.retain_controller(claims.retain_controller());
                } else if mount_intent.verify_absent().is_ok() {
                    let _ = claims
                        .change(|journal, owner| journal.removed(owner, mount_intent.label()));
                    let _ = pins.abort_publication(generation, mount_intent);
                }
                Err(error)
            }
        }
    }

    /// Retry an outstanding startup failure under the exact generation and planned mount.
    pub fn recover_startup(
        pins: &mut LanePins,
        generation: &Generation,
        mount: &MountIntent,
        recovery: &mut PublicationStartupError,
    ) -> io::Result<()> {
        let controller = pins.journal();
        if !pins.owns_startup(generation, mount)
            || recovery.path() != mount.path()
            || !recovery.matches_controller(controller.as_ref())
        {
            return Err(Errno::STALE.into());
        }
        let mut claims = Claims::lock(controller.as_ref(), generation)?;
        recovery.recover()?;
        mount.verify_absent()?;
        let release = claims.change(|journal, owner| journal.removed(owner, mount.label()));
        pins.abort_publication(generation, mount)
            .map_err(|_| Errno::STALE)?;
        recovery.retain_controller(None);
        release
    }

    fn mount(
        tree: Arc<SourceTree>,
        generation: &Generation,
        mount_intent: &MountIntent,
        logical_root: &Path,
        policy: [u8; 32],
        bind: impl FnMut(Bind) -> io::Result<()>,
    ) -> io::Result<Self> {
        validate_logical_root(logical_root)?;
        let source = filesystem::ReadOnlySource::new(Arc::clone(&tree));
        let mount = Mount::publish_claimed(source, mount_intent, bind)?;
        Ok(Self {
            mount: Some(mount),
            generation: generation.clone(),
            intent: SourceIntent {
                manifest: tree.digest(),
                policy,
                logical_root: logical_root.to_path_buf(),
            },
            tree: Some(tree),
            controller: None,
            directory_projection: DirectoryProjection::current(),
        })
    }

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
        if !pins.matches_publication(&self.generation, &self.intent, mount.identity()) {
            return Err(Errno::STALE.into());
        }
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
    pub fn retire(&mut self, pins: &mut LanePins) -> io::Result<()> {
        self.retire_with(pins, Mount::retire)
    }

    fn retire_with(
        &mut self,
        pins: &mut LanePins,
        detach: impl FnOnce(&mut Mount) -> io::Result<()>,
    ) -> io::Result<()> {
        let controller = pins.journal();
        if !same_controller(self.controller.as_ref(), controller.as_ref()) {
            return Err(Errno::STALE.into());
        }
        let mount = self.mount.as_mut().ok_or(Errno::STALE)?;
        let provider = mount.identity();
        pins.retire_publication(&self.generation, &self.intent, provider)
            .map_err(|error| match error {
                crate::lanes::PinError::Busy => Errno::BUSY,
                _ => Errno::STALE,
            })?;
        let mut claims = Claims::lock(controller.as_ref(), &self.generation)?;
        detach(mount)?;
        claims.change(|journal, owner| journal.removed(owner, mount.label()))?;
        pins.finish_publication(&self.generation, &self.intent, provider)
            .map_err(|_| Errno::STALE)?;
        self.mount = None;
        self.tree = None;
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
    pub(in crate::lanes) fn belongs_to(&self, pins: &LanePins) -> bool {
        std::ptr::eq(self._pins, pins)
    }

    pub(in crate::lanes) fn provider_path(&self) -> io::Result<&Path> {
        self.mount.verify_name()?;
        Ok(self.mount.path())
    }

    pub fn generation(&self) -> &Generation {
        &self.source.generation
    }

    pub fn registration(&self) -> &Registration {
        &self.registration
    }

    pub fn manifest_digest(&self) -> [u8; 32] {
        self.source.intent.manifest
    }

    pub fn view_policy(&self) -> [u8; 32] {
        self.source.intent.policy
    }

    pub(crate) fn owns_output_journal(&self, control: RootIdentity, writer: &Registration) -> bool {
        self._pins.journal().is_some_and(|journal| {
            crate::lanes::journal::try_lock(&journal)
                .is_ok_and(|journal| journal.owns_output(control, writer))
        })
    }

    pub(crate) fn retained_bytes(&self) -> Option<u64> {
        self.source.tree.as_ref().map(|tree| tree.retained_bytes())
    }

    pub fn directory_projection(&self) -> Option<DirectoryProjection> {
        Some(self.source.directory_projection)
    }

    pub fn provider_root(&self) -> RootIdentity {
        self.mount.identity()
    }

    // The output verifier resolves the name on its bounded reader, relative to its pinned
    // backing, and checks that the provider still has this grant's exact root.
    pub(crate) fn output_provider_path(&self) -> &Path {
        self.mount.path()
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
            logical_root: &self.source.intent.logical_root,
            private_shm_bytes,
        })
    }

    /// Recheck a descriptor opened at the logical root from inside the entered view. A bind
    /// mount gets its own mount ID. Its backing device and inode must still be this provider.
    /// Disallow nested mounts that could replace any file or directory in the frozen view.
    pub fn verify_entered(&self, root: impl AsFd) -> io::Result<EnteredSource<'_>> {
        self.verify_entered_before(root, fast_gate_observe::probe::deadline(None))
    }

    /// The launcher's in-namespace check. Verify mount topology instead of touching every
    /// source entry. The caller opens the logical root inside the final, controlled namespace.
    pub fn verify_current_namespace(&self, root: impl AsFd) -> io::Result<EnteredSource<'_>> {
        let root = root.as_fd();
        let actual = check_projection(root, self.provider_root(), std::iter::empty(), None)?;
        projection::without_submounts(root)?;
        Ok(EnteredSource {
            identity: actual,
            grant: self,
        })
    }
}

fn check_projection<'a>(
    root: impl AsFd,
    expected: RootIdentity,
    paths: impl IntoIterator<Item = &'a Path>,
    deadline: Option<Instant>,
) -> io::Result<RootIdentity> {
    let actual = read_only_identity(&root)?;
    if (actual.device, actual.inode) != (expected.device, expected.inode) {
        return Err(Errno::STALE.into());
    }
    for path in paths {
        if let Some(deadline) = deadline {
            fast_gate_observe::probe::remaining(deadline)?;
        }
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
    pub fn directory_projection(&self) -> Option<DirectoryProjection> {
        self.grant.directory_projection()
    }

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
