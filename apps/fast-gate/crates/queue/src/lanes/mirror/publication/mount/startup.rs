use super::{Mount, Mountpoint, ReadOnlySource, helper, open_mount, read_only_identity};
use crate::lanes::RootIdentity;
use crate::model::RunId;
use fuser::{BackgroundSession, Config, Session, SessionACL};
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Exact mount name and backing parent chosen before the coordinator funds startup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MountIntent {
    path: PathBuf,
    parent: RootIdentity,
    label: String,
}

impl MountIntent {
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
        let id = RunId::generate();
        Ok(Self {
            path: parent.join(format!(".source-{id}")),
            parent: RootIdentity::read(open_mount(parent)?)?,
            label: format!("fast-gate-source-{id}"),
        })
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

    pub(in crate::lanes) fn verify_absent(&self) -> io::Result<()> {
        use crate::lanes::fs::entry;
        let (parent, name) = self
            .path
            .parent()
            .zip(self.path.file_name())
            .ok_or(Errno::INVAL)?;
        let parent = open_mount(parent)?;
        if RootIdentity::read(&parent)? != self.parent
            || super::super::projection::publication_mount(
                &self.path,
                self.parent.mount,
                &self.label,
            )?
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
    observed: Option<u64>,
    session: Option<BackgroundSession>,
    connection: Option<OwnedFd>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Cut {
    HelperReturned,
    SessionStarted,
}

pub(super) fn publish(
    source: ReadOnlySource,
    intent: &MountIntent,
    cut: impl Fn(Cut) -> io::Result<()>,
) -> io::Result<Mount> {
    let mut opening = Startup {
        location: Mountpoint::create(intent)?,
        observed: None,
        session: None,
        connection: None,
    };
    match opening.start(source, cut) {
        Ok((root, identity)) => Ok(Mount {
            root: Some(root),
            session: opening.session,
            connection: opening.connection.ok_or(Errno::STALE)?,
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
        cut: impl Fn(Cut) -> io::Result<()>,
    ) -> io::Result<(OwnedFd, RootIdentity)> {
        self.location.base.verify_name()?;
        let device = helper::mount(&self.location.path, &self.location.label)?;
        cut(Cut::HelperReturned)?;
        self.observed = Some(self.location.observe()?.ok_or(Errno::STALE)?);
        let connection = rustix::io::fcntl_dupfd_cloexec(&device, 0)?;
        let session =
            Session::from_fd(source, device, SessionACL::Owner, Config::default())?.spawn()?;
        self.connection = Some(connection);
        self.session = Some(session);
        let root = self.location.open_bound()?;
        // Force an INIT and a provider reply before checking or tearing down the new mount.
        std::fs::read_dir(&self.location.path)?.next().transpose()?;
        cut(Cut::SessionStarted)?;
        let identity = read_only_identity(&root)?;
        if self.observed != Some(identity.mount) {
            return Err(Errno::STALE.into());
        }
        Ok((root, identity))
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
                },
            ),
        }
    }

    fn cleanup(&mut self) -> io::Result<()> {
        if let Some(mount) = self.location.observe()? {
            if self.observed.is_some_and(|expected| expected != mount) {
                return Err(Errno::STALE.into());
            }
            self.observed = Some(mount);
            let unmounted = helper::unmount(&self.location.path);
            if self.location.observe()?.is_some() {
                return Err(unmounted.err().unwrap_or_else(|| Errno::BUSY.into()));
            }
        }
        if let Some(fd) = &self.connection
            && !helper::connection_ended(fd)?
        {
            return Err(Errno::BUSY.into());
        }
        if let Some(session) = self.session.take() {
            session.join()?;
        }
        self.location.base.remove_empty()?;
        Ok(())
    }
}

/// Startup failed and exact cleanup still needs retry. The coordinator keeps its funded intent
/// through recovery, even if this process terminates before retrying it.
pub struct PublicationStartupError {
    cause: io::Error,
    cleanup: io::Error,
    claim: Startup,
}

impl PublicationStartupError {
    pub fn path(&self) -> &Path {
        &self.claim.location.path
    }

    pub fn recover(&mut self) -> io::Result<()> {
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
mod tests {
    use super::*;
    use crate::lanes::mirror::tests::fixture;
    use crate::lanes::{Mirror, Snapshot, Source};
    use std::ffi::OsStr;
    use std::fs::File;
    use std::num::NonZeroU64;

    #[test]
    #[ignore = "requires an approved unprivileged FUSE mount"]
    fn publication_startup_recovers_after_helper_and_session_failures() {
        let (temp, lane, mut pins, owner) = fixture();
        let parent = File::open(temp.path()).unwrap();
        let mut mirror = Mirror::create(lane, &parent, OsStr::new("staging")).unwrap();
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
                super::super::projection::publication_mount(
                    intent.path(),
                    intent.parent_identity().mount,
                    intent.label()
                )
                .unwrap(),
                None
            );
            assert!(!intent.path().exists());
        }
    }
}
