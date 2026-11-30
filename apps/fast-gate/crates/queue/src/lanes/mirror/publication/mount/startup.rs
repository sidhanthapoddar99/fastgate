use super::{
    Mount, Mountpoint, Phase, ReadOnlySource, Removal, helper, open_mount, read_only_identity,
};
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
    nonce: RunId,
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
        let id = crate::lanes::journal::fresh_nonce()?;
        Ok(Self {
            path: parent.join(format!(".source-{id}")),
            parent: RootIdentity::read(open_mount(parent)?)?,
            label: format!("fast-gate-source-{id}"),
            nonce: id,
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
    removal: Removal,
    session: Option<BackgroundSession>,
    connection: Option<OwnedFd>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Cut {
    HelperReturned,
    SessionStarted,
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
    bind_base: impl FnOnce(RootIdentity) -> io::Result<()>,
    cut: impl Fn(Cut) -> io::Result<()>,
) -> io::Result<Mount> {
    let mut opening = Startup {
        location: Mountpoint::create(intent)?,
        removal: Removal::Inspect(None),
        session: None,
        connection: None,
    };
    match bind_base(opening.location.base.identity).and_then(|()| opening.start(source, cut)) {
        Ok((root, identity)) => Ok(Mount {
            phase: Phase::Active(root),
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
        let observed = self.location.observe()?.ok_or(Errno::STALE)?;
        self.removal = Removal::Inspect(Some(observed));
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
        if observed != identity.mount {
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
