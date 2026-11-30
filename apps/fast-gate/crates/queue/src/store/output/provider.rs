use super::{Move, OutputWriter, Phase, RootIdentity, Store, io, refused};
use crate::jobs::output::OutputProviderRoot;
use crate::model::Registration;
use fast_gate_diag::Result;
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use std::num::NonZeroU64;
use std::path::Path;

pub(super) const NAME: &str = ".fastgate-provider";
pub(super) const PAYLOAD: &str = "payload";
pub(super) const PROVIDER_COPIES: u64 = 3;

impl Store {
    pub(crate) fn output_provider_root(
        &self,
        writer: &OutputWriter,
        registration: &Registration,
    ) -> Result<OutputProviderRoot> {
        let run = &registration.run;
        let claim = self
            .output_claim(run)?
            .filter(|record| record.id == writer.id)
            .ok_or_else(|| refused(run, "the provider does not have an output claim"))?;
        let Phase::Measured {
            allocation, root, ..
        } = claim.phase
        else {
            return Err(refused(
                run,
                "the provider needs the retired writer's measured root",
            ));
        };
        if allocation.producer != *registration {
            return Err(refused(run, "another registration owns the output backing"));
        }
        if RootIdentity::durable(&*writer.fd).ok() != Some(root) {
            return Err(refused(run, "its output directory changed identity"));
        }
        let limit = provider_limit(claim.manifest.provider_ram)
            .ok_or_else(|| refused(run, "its provider cannot fit a bounded snapshot"))?;
        let fd = &*writer.fd;
        let path = writer.path().join(NAME);
        fs::mkdirat(fd, NAME, Mode::RWXU).map_err(|error| io(&path, "created", &error.into()))?;
        let parent = child(fd, NAME, &path)?;
        for name in ["control", PAYLOAD] {
            fs::mkdirat(&parent, name, Mode::RWXU)
                .map_err(|error| io(&path.join(name), "created", &error.into()))?;
        }
        let control = path.join("control");
        let control_fd = child(&parent, "control", &control)?;
        let identity = RootIdentity::durable(control_fd)
            .map_err(|error| io(&control, "identified", &error.into()))?;
        fs::fsync(&parent)
            .and_then(|()| fs::fsync(fd))
            .map_err(|error| io(&path, "synced", &error.into()))?;
        let end = self.job_deadline(registration)?;
        crate::bounded_io::within(Some(end), || {
            self.change_output(&claim.id, Move::Protect(registration.clone(), identity))
        })?;
        Ok(OutputProviderRoot {
            control,
            identity,
            parent: path.join(PAYLOAD),
            limit,
        })
    }
}

pub(super) fn provider_limit(ram: u64) -> Option<NonZeroU64> {
    // The snapshot builder can briefly hold input bytes, a sealed archive and page-cache data.
    NonZeroU64::new(ram / PROVIDER_COPIES)
}

fn child(parent: impl rustix::fd::AsFd, name: &str, path: &Path) -> Result<rustix::fd::OwnedFd> {
    fs::openat2(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .map_err(|error| io(path, "pinned", &error.into()))
}
