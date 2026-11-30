use super::{
    Mount, Mountpoint, Phase, ReadOnlySource, Removal, helper, open_mount, read_only_identity,
};
use crate::lanes::RootIdentity;
use crate::lanes::mirror::publication::claims::{Controller, same_controller};
use crate::model::RunId;
use fuser::{BackgroundSession, Config, Session, SessionACL};
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Exact mount name and backing parent chosen before the coordinator funds startup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MountIntent {
    path: PathBuf,
    parent: RootIdentity,
    label: String,
    nonce: RunId,
}

impl MountIntent {
    /// Publish a source view outside all prepare mounts. The stage stays under its own budget.
    pub fn isolated() -> io::Result<Self> {
        let root = fast_gate_process::sandbox::ViewRoot::claim()?;
        let intent = Self::plan(root.path())?;
        if RootIdentity::durable(&root)? != intent.parent_identity() {
            return Err(Errno::STALE.into());
        }
        Ok(intent)
    }

    pub fn plan(parent: &Path) -> io::Result<Self> {
        let normalized: PathBuf = parent.components().collect();
        if !parent.is_absolute()
            || normalized.as_os_str() != parent.as_os_str()
            || parent
                .components()
                .any(|part| part == std::path::Component::ParentDir)
        {
            return Err(Errno::INVAL.into());
        }
        let id = crate::lanes::journal::fresh_nonce()?;
        Ok(Self {
            path: parent.join(format!(".source-{id}")),
            parent: RootIdentity::durable(open_mount(parent)?)?,
            label: format!("fast-gate-source-{id}"),
            nonce: id,
        })
    }

    #[cfg(test)]
    pub(in crate::lanes::mirror::publication) fn relabel(&self, label: &str) -> Self {
        Self {
            label: label.into(),
            ..self.clone()
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn parent_identity(&self) -> RootIdentity {
        self.parent
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub(in crate::lanes) fn claim(&self) -> io::Result<crate::lanes::journal::Object> {
        use crate::lanes::journal::{Kind, Object};
        let (parent, filename) = self
            .path
            .parent()
            .zip(self.path.file_name())
            .ok_or(Errno::INVAL)?;
        Ok(Object {
            nonce: self.nonce.clone(),
            parent: parent.to_path_buf(),
            parent_identity: self.parent,
            name: filename.to_str().ok_or(Errno::INVAL)?.into(),
            kind: Kind::Mount {
                label: self.label.clone(),
            },
            bound: None,
            provider: None,
            temporary_name: None,
        })
    }

    pub(in crate::lanes) fn verify_absent(&self) -> io::Result<()> {
        use crate::lanes::fs::entry;
        let (parent, name) = self
            .path
            .parent()
            .zip(self.path.file_name())
            .ok_or(Errno::INVAL)?;
        let parent = open_mount(parent)?;
        if RootIdentity::durable(&parent)? != self.parent
            || super::super::projection::publication_mount(&self.path, &parent, &self.label)?
                .is_some()
        {
            return Err(Errno::STALE.into());
        }
        match entry(&parent, name) {
            Err(Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
            Ok(_) => Err(Errno::BUSY.into()),
        }
    }
}

struct Startup {
    location: Mountpoint,
    removal: Removal,
    session: Option<BackgroundSession>,
    connection: Option<OwnedFd>,
    pending: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Cut {
    HelperReturned,
    Observing,
    SessionStarted,
}

pub(in crate::lanes::mirror::publication) enum Bind {
    Base(RootIdentity),
    Pending,
    Provider(RootIdentity),
}

struct PendingMount(Option<Startup>);

impl Drop for PendingMount {
    fn drop(&mut self) {
        if let Some(startup) = &mut self.0 {
            let _ = startup.cleanup();
        }
    }
}

#[cfg(test)]
pub(super) fn publish(
    source: ReadOnlySource,
    intent: &MountIntent,
    cut: impl Fn(Cut) -> io::Result<()>,
) -> io::Result<Mount> {
    publish_claimed(source, intent, |_| Ok(()), cut)
}

pub(super) fn publish_claimed(
    source: ReadOnlySource,
    intent: &MountIntent,
    mut bind: impl FnMut(Bind) -> io::Result<()>,
    cut: impl Fn(Cut) -> io::Result<()>,
) -> io::Result<Mount> {
    let mut pending = PendingMount(Some(Startup {
        location: Mountpoint::create(intent)?,
        removal: Removal::Inspect(None),
        session: None,
        connection: None,
        pending: false,
    }));
    let opening = pending.0.as_mut().expect("pending mount");
    let result = bind(Bind::Base(opening.location.base.identity))
        .and_then(|()| opening.start(source, &mut bind, cut))
        .and_then(|(root, identity)| {
            if opening.connection.is_none() {
                return Err(Errno::STALE.into());
            }
            bind(Bind::Provider(identity))?;
            let connection = opening
                .connection
                .take()
                .expect("verified provider connection");
            Ok((root, identity, connection))
        });
    let opening = pending.0.take().expect("pending mount");
    match result {
        Ok((root, identity, connection)) => Ok(Mount {
            phase: Phase::Active(root),
            session: opening.session,
            connection,
            location: opening.location,
            identity,
        }),
        Err(error) => Err(opening.failed(error)),
    }
}

impl Startup {
    fn start(
        &mut self,
        source: ReadOnlySource,
        bind: &mut impl FnMut(Bind) -> io::Result<()>,
        cut: impl Fn(Cut) -> io::Result<()>,
    ) -> io::Result<(OwnedFd, RootIdentity)> {
        self.location.base.verify_name()?;
        bind(Bind::Pending)?;
        self.pending = true;
        self.connection = Some(helper::mount(&self.location.path, &self.location.label)?);
        #[cfg(test)]
        if let Some(cut) = AFTER_MOUNT.take() {
            cut();
        }
        cut(Cut::HelperReturned)?;
        let observed = self.observe_first(&cut)?;
        self.removal = Removal::Inspect(Some(observed));
        let connection = self.connection.as_ref().ok_or(Errno::STALE)?;
        let device = rustix::io::fcntl_dupfd_cloexec(connection, 0)?;
        let session =
            Session::from_fd(source, device, SessionACL::Owner, Config::default())?.spawn()?;
        self.session = Some(session);
        let root = self.location.open_bound()?;
        // Force an INIT and a provider reply before checking or tearing down the new mount.
        std::fs::read_dir(&self.location.path)?.next().transpose()?;
        cut(Cut::SessionStarted)?;
        let identity = read_only_identity(&root)?;
        if observed != identity.mount {
            return Err(Errno::STALE.into());
        }
        Ok((root, identity))
    }

    fn observe_first(&self, cut: &impl Fn(Cut) -> io::Result<()>) -> io::Result<u64> {
        let end = Instant::now() + crate::bounded_io::READ_TIMEOUT;
        while Instant::now() < end {
            match cut(Cut::Observing).and_then(|()| self.location.observe_before(end)) {
                Ok(Some(id)) if Instant::now() < end => return Ok(id),
                Ok(_) => {}
                Err(error) => match Errno::from_io_error(&error) {
                    Some(
                        Errno::AGAIN | Errno::INTR | Errno::IO | Errno::NOENT | Errno::NOTCONN,
                    ) => {}
                    _ => return Err(error),
                },
            }
            std::thread::sleep(
                end.saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(5)),
            );
        }
        Err(Errno::TIMEDOUT.into())
    }

    fn failed(mut self, cause: io::Error) -> io::Error {
        match self.cleanup() {
            Ok(()) => cause,
            Err(cleanup) => io::Error::new(
                cause.kind(),
                PublicationStartupError {
                    cause,
                    cleanup,
                    claim: self,
                    controller: None,
                },
            ),
        }
    }

    fn cleanup(&mut self) -> io::Result<()> {
        if self.pending && matches!(self.removal, Removal::Inspect(None)) {
            let end = Instant::now() + crate::bounded_io::READ_TIMEOUT;
            self.removal = Removal::Inspect(self.location.observe_before(end)?);
        }
        self.removal.progress(
            &self.location,
            self.connection.as_ref(),
            &mut self.session,
            Mountpoint::observe,
            helper::unmount,
        )
    }
}

/// Startup failed and exact cleanup still needs retry. The coordinator keeps its funded intent
/// through recovery, even if this process terminates before retrying it.
pub struct PublicationStartupError {
    cause: io::Error,
    cleanup: io::Error,
    claim: Startup,
    controller: Option<Controller>,
}

impl PublicationStartupError {
    pub fn path(&self) -> &Path {
        &self.claim.location.path
    }

    pub(in crate::lanes::mirror::publication) fn retain_controller(
        &mut self,
        controller: Option<Controller>,
    ) {
        self.controller = controller;
    }

    pub(in crate::lanes::mirror::publication) fn matches_controller(
        &self,
        controller: Option<&Controller>,
    ) -> bool {
        same_controller(self.controller.as_ref(), controller)
    }

    pub(in crate::lanes::mirror::publication) fn recover(&mut self) -> io::Result<()> {
        self.claim.cleanup()
    }
}

impl fmt::Debug for PublicationStartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PublicationStartupError")
            .field("path", &self.path())
            .field("cause", &self.cause)
            .field("cleanup", &self.cleanup)
            .finish_non_exhaustive()
    }
}

impl fmt::Display for PublicationStartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "source publication failed and needs cleanup: {}; {}",
            self.cause, self.cleanup
        )
    }
}

impl std::error::Error for PublicationStartupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

#[cfg(test)]
type MountCut = Box<dyn FnOnce()>;

#[cfg(test)]
thread_local! {
    static AFTER_MOUNT: std::cell::RefCell<Option<MountCut>> = std::cell::RefCell::new(None);
}

#[cfg(test)]
pub(in crate::lanes::mirror::publication) fn after_mount(cut: impl FnOnce() + 'static) {
    assert!(AFTER_MOUNT.replace(Some(Box::new(cut))).is_none());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lanes::mirror::tests::fixture;
    use crate::lanes::{Mirror, Snapshot, Source};
    use std::ffi::OsStr;
    use std::fs::File;
    use std::num::NonZeroU64;

    #[test]
    #[ignore = "requires an approved unprivileged FUSE mount"]
    fn first_mount_observation_retries_a_transient_failure() {
        let (temp, lane, mut pins, owner) = fixture();
        let parent = File::open(temp.path()).unwrap();
        let mut mirror = Mirror::create_unclaimed(lane, &parent, OsStr::new("staging")).unwrap();
        let generation = pins.begin_write(owner).unwrap();
        let snapshot = Snapshot::new([(
            "input".into(),
            Source::File {
                bytes: b"fixture",
                executable: false,
            },
        )])
        .unwrap();
        mirror.prepare(&generation, &snapshot).unwrap();
        let tree = mirror
            .freeze_source(&generation, NonZeroU64::new(32).unwrap())
            .unwrap();
        let intent = MountIntent::plan(temp.path()).unwrap();
        let attempts = std::cell::Cell::new(0);
        let mut active = publish(ReadOnlySource::new(tree), &intent, |cut| {
            if cut == Cut::Observing {
                attempts.set(attempts.get() + 1);
                if attempts.get() == 1 {
                    return Err(Errno::IO.into());
                }
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(attempts.get(), 2);
        assert_eq!(
            std::fs::read(intent.path().join("input")).unwrap(),
            b"fixture"
        );
        active.retire().unwrap();
        intent.verify_absent().unwrap();
    }

    #[test]
    #[ignore = "requires an approved unprivileged FUSE mount"]
    fn publication_startup_recovers_after_helper_and_session_failures() {
        let (temp, lane, mut pins, owner) = fixture();
        let parent = File::open(temp.path()).unwrap();
        let mut mirror = Mirror::create_unclaimed(lane, &parent, OsStr::new("staging")).unwrap();
        let generation = pins.begin_write(owner).unwrap();
        let snapshot = Snapshot::new([(
            "input".into(),
            Source::File {
                bytes: b"fixture",
                executable: false,
            },
        )])
        .unwrap();
        mirror.prepare(&generation, &snapshot).unwrap();
        for failure in [Cut::HelperReturned, Cut::SessionStarted] {
            let intent = MountIntent::plan(temp.path()).unwrap();
            let tree = mirror
                .freeze_source(&generation, NonZeroU64::new(32).unwrap())
                .unwrap();
            let error = publish(ReadOnlySource::new(tree), &intent, |current| {
                if current == failure {
                    Err(Errno::IO.into())
                } else {
                    Ok(())
                }
            })
            .err()
            .expect("injected startup failure");
            if let Ok(mut recoverable) = error.downcast::<PublicationStartupError>() {
                assert_eq!(recoverable.path(), intent.path());
                recoverable.recover().unwrap();
            }
            assert_eq!(
                super::super::projection::publication_mount(intent.path(), &parent, intent.label())
                    .unwrap(),
                None
            );
            assert!(!intent.path().exists());
        }
    }
}
