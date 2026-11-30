use super::ApprovedCargo;
use super::route::{ManagedCargo, OutputRoute};
use crate::lanes::{Generation, LanePins, RootIdentity, SourceGrant};
use crate::model::Registration;
use crate::{Ended, Finished, Launch, Lease, Started};
use fast_gate_diag::Result;
use rustix::fd::AsRawFd;
use rustix::fs::{self, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;
use std::path::{Component, Path};

/// A typed managed Cargo launch under an exact lane writer registration.
pub struct StartedCargo<'source> {
    started: Box<Started>,
    execution: CargoExecution,
    _source: &'source SourceGrant<'source>,
    _tool: ApprovedCargo,
}

/// The observed placement of a successfully retired managed Cargo process.
pub struct RetiredCargo(pub(super) CargoExecution);

impl RetiredCargo {
    pub(in crate::lanes) fn source(&self) -> [u8; 32] {
        self.0.source
    }
    pub(in crate::lanes) fn generation(&self) -> &Generation {
        &self.0.generation
    }

    pub(in crate::lanes) fn owner(&self) -> &Registration {
        &self.0.owner
    }

    #[cfg(test)]
    pub(in crate::lanes) fn fixture(
        generation: &Generation,
        owner: &Registration,
        invocation: &ManagedCargo,
        source: [u8; 32],
    ) -> Self {
        Self(CargoExecution {
            generation: generation.clone(),
            owner: owner.clone(),
            source,
            route: invocation.route.clone(),
            roots: invocation
                .route
                .open()
                .unwrap()
                .map(|(_, identity)| identity),
        })
    }
}

pub(super) struct CargoExecution {
    pub generation: Generation,
    pub owner: Registration,
    pub source: [u8; 32],
    pub route: OutputRoute,
    pub roots: [RootIdentity; 2],
}

impl ManagedCargo {
    pub fn launch<'source>(
        mut self,
        lease: &mut Lease,
        pins: &LanePins,
        generation: &Generation,
        source: &'source SourceGrant<'source>,
        tool: ApprovedCargo,
    ) -> Result<Option<StartedCargo<'source>>> {
        let issue = |reason| crate::store::io(&self.cwd, "verified for managed Cargo", &reason);
        let owner = lease.record().ticket.registration();
        if lease.is_inherited()
            || !pins.can_publish_source(generation, &owner)
            || source.generation() != generation
            || source.registration() != &owner
            || !source.belongs_to(pins)
            || Path::new(&self.argv[0]) != tool.original
        {
            return Err(issue(Errno::STALE.into()));
        }
        let cwd = self
            .verify_source_paths(source)
            .map_err(|error| issue(error.into()))?;
        let opened = self.route.open().map_err(|error| issue(error.into()))?;
        let roots = [opened[0].1, opened[1].1];
        if let Some(warm) = pins
            .cargo_reuse(generation)
            .map_err(|_| issue(Errno::STALE.into()))?
        {
            if warm.manifest != source.manifest_digest() {
                return Err(issue(Errno::STALE.into()));
            }
            warm.verify_route(&self.route, roots)
                .map_err(|error| issue(error.into()))?;
        } else {
            for (fd, _) in &opened {
                require_empty(fd).map_err(|error| issue(error.into()))?;
            }
        }
        self.argv[0] = tool.exec_path().into_os_string();
        let launch = pins.launch_pinned(generation, lease, &self.argv, |command| {
            command.current_dir(format!(
                "/proc/{}/fd/{}",
                std::process::id(),
                cwd.as_raw_fd()
            ));
        })?;
        let Launch::Started(started) = launch else {
            return Ok(None);
        };
        Ok(Some(StartedCargo {
            started,
            execution: CargoExecution {
                generation: generation.clone(),
                owner,
                source: source.manifest_digest(),
                route: self.route,
                roots,
            },
            _source: source,
            _tool: tool,
        }))
    }

    pub(in crate::lanes) fn verify_source_paths(
        &self,
        source: &SourceGrant<'_>,
    ) -> rustix::io::Result<rustix::fd::OwnedFd> {
        use crate::lanes::fs::{WITHIN, directory};
        let root_path = source
            .provider_path()
            .map_err(|error| Errno::from_io_error(&error).unwrap_or(Errno::IO))?;
        let root = fs::open(
            root_path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        source
            .verify_current_namespace(&root)
            .map_err(|_| Errno::STALE)?;
        let relative = self.cwd.strip_prefix(root_path).map_err(|_| Errno::STALE)?;
        let cwd = directory(
            &root,
            if relative.as_os_str().is_empty() {
                Path::new(".")
            } else {
                relative
            },
        )?;
        let manifest = if self.manifest.is_absolute() {
            self.manifest
                .strip_prefix(root_path)
                .map_err(|_| Errno::STALE)?
        } else {
            &self.manifest
        };
        if manifest
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        {
            return Err(Errno::STALE);
        }
        let base = if self.manifest.is_absolute() {
            &root
        } else {
            &cwd
        };
        let file = fs::openat2(
            base,
            manifest,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            WITHIN,
        )?;
        if FileType::from_raw_mode(fs::fstat(file)?.st_mode) != FileType::RegularFile {
            return Err(Errno::STALE);
        }
        Ok(cwd)
    }
}

impl StartedCargo<'_> {
    pub fn wait(self) -> Result<(Finished, Option<RetiredCargo>)> {
        let finished = self.started.wait()?;
        let receipt = (matches!(&finished.ended, Ended::Exited(exit) if exit.success())
            && finished.left == 0
            && self.execution.verify_roots())
        .then_some(RetiredCargo(self.execution));
        Ok((finished, receipt))
    }
}

fn require_empty(fd: &rustix::fd::OwnedFd) -> rustix::io::Result<()> {
    for entry in Dir::read_from(fd)? {
        if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
            return Err(Errno::EXIST);
        }
    }
    Ok(())
}

impl CargoExecution {
    fn verify_roots(&self) -> bool {
        self.route
            .open()
            .is_ok_and(|roots| roots.map(|(_, identity)| identity) == self.roots)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unanchored_output_backing_must_be_empty() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let fd = fs::open(path, OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
        assert!(require_empty(&fd).is_ok());
        std::fs::write(path.join("old-output"), b"B").unwrap();
        assert_eq!(require_empty(&fd), Err(Errno::EXIST));
    }
}
