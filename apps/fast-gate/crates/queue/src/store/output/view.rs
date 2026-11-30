use super::{GenerationId, Phase, PublishedView, RootIdentity, Store, backing, boot_id, refused};
use crate::bounded_io::{self, MonotonicDeadline};
use crate::jobs::lifecycle::{Handoff, Phase as JobPhase};
use crate::jobs::output::{OutputCommit, OutputRole, OutputView};
use crate::model::Registration;
use fast_gate_diag::Result;
use rustix::fd::{AsFd, AsRawFd, OwnedFd};
use rustix::fs::{self, Mode, OFlags, ResolveFlags, StatVfsMountFlags};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl Store {
    pub(crate) fn verify_output_view(
        &self,
        registration: &Registration,
        generation: &GenerationId,
        role: OutputRole,
    ) -> Result<OutputView> {
        let a = self.admission()?;
        let run = &registration.run;
        let lease = self.output_lease(registration)?;
        let expected = match role {
            OutputRole::Producer => {
                lease.ticket.output_bindings.produces.as_ref() == Some(generation)
            }
            OutputRole::Reader => lease.ticket.output_bindings.reads.contains(generation),
        };
        if !expected {
            return Err(refused(
                run,
                "its submitted job did not authorize this output use",
            ));
        }
        let (_, job) = self
            .granted_job(registration)?
            .filter(|(_, job)| job.invocation() == generation.invocation() && job.live())
            .ok_or_else(|| refused(run, "the output belongs to another job or invocation"))?;
        if !matches!(
            job.phase(),
            JobPhase::Admitted {
                handoff: Handoff::Consumed(_),
                ..
            } | JobPhase::Running(_)
        ) || self.registered_launch(registration)?.stage != crate::store::Stage::Running
            || self.cancelled(registration)?
        {
            return Err(refused(run, "its job has no live authorized output use"));
        }
        let record = self
            .output_claim(generation.producer())?
            .filter(|record| {
                record.id == *generation && boot_id().ok() == Some(record.boot.as_str())
            })
            .ok_or_else(|| refused(run, "the requested generation could not be verified"))?;
        a.release()
            .map_err(|error| crate::store::io(self.root(), "unlocked", &error))?;
        let deadline = output_deadline(&job)?;
        match (&record.phase, role) {
            (Phase::Filling { allocation, root }, OutputRole::Producer)
                if allocation.producer == *registration =>
            {
                backing::open_bound(run, &record.boot, allocation, *root)?;
                Ok(OutputView::Producer {
                    generation: record.id,
                    root: allocation.path(),
                })
            }
            (Phase::Published { view, .. }, OutputRole::Reader)
                if record.manifest.consumers.contains(run) =>
            {
                inspect_published(view, deadline, None).map_err(|error| {
                    refused(
                        run,
                        &format!("its protected output view could not be verified: {error}"),
                    )
                })?;
                self.record_output_read(registration, OutputRead::new(generation.clone(), view))?;
                Ok(OutputView::Reader {
                    generation: record.id,
                    root: view.path.clone(),
                    digest: view.digest,
                })
            }
            _ => Err(refused(
                run,
                "its output role does not match the live generation",
            )),
        }
    }
    fn output_lease(&self, registration: &Registration) -> Result<crate::model::Lease> {
        let run = &registration.run;
        self.read_lease(&self.lease_path(run))?
            .filter(|lease| lease.ticket.registration() == *registration)
            .ok_or_else(|| refused(run, "its exact output lease is missing"))
    }

    fn record_output_read(&self, registration: &Registration, read: OutputRead) -> Result<()> {
        let a = self.admission()?;
        let mut launch = self.registered_launch(registration)?;
        if launch.stage != crate::store::Stage::Running || self.cancelled(registration)? {
            return Err(refused(
                &registration.run,
                "its output reader is no longer live",
            ));
        }
        if !launch.output_reads.contains(&read) {
            launch.output_reads.push(read);
            self.write_launch(&a, &registration.run, &launch)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OutputRead {
    generation: GenerationId,
    identity: RootIdentity,
    digest: [u8; 32],
}

impl OutputRead {
    fn new(generation: GenerationId, view: &PublishedView) -> Self {
        Self {
            generation,
            identity: view.identity,
            digest: view.digest,
        }
    }
}

/// The expensive generated-content check runs once the reader tree has retired.
#[derive(Clone, Copy)]
pub(crate) enum InputCheck {
    Handoff,
    Retirement,
}

impl Store {
    pub(crate) fn verify_output_inputs(
        &self,
        registration: &Registration,
        check: InputCheck,
    ) -> Result<()> {
        let inputs = self.output_lease(registration)?.ticket.output_bindings;
        if inputs.reads.is_empty() {
            return Ok(());
        }
        let run = &registration.run;
        let (_, job) = self
            .granted_job(registration)?
            .ok_or_else(|| refused(run, "its output reader has no exact job grant"))?;
        let deadline = output_deadline(&job)?;
        let launch = self.registered_launch(registration)?;
        for id in inputs.reads {
            let output = self
                .output_claim(id.producer())?
                .filter(|output| {
                    output.id == id
                        && output.id.invocation() == job.invocation()
                        && output.manifest.consumers.contains(run)
                })
                .ok_or_else(|| refused(run, "a required shared output claim is missing"))?;
            let Phase::Published { view, .. } = output.phase else {
                return Err(refused(job.id(), "a shared output is no longer published"));
            };
            let content = match check {
                InputCheck::Handoff => None,
                InputCheck::Retirement => {
                    if !launch.output_reads.contains(&OutputRead::new(id, &view)) {
                        return Err(refused(run, "its exact shared output view was not entered"));
                    }
                    Some((output.manifest.logical_root, output.manifest.cap.bytes()))
                }
            };
            inspect_published(&view, deadline, content).map_err(|error| {
                refused(
                    run,
                    &format!("its shared output could not be verified: {error}"),
                )
            })?;
        }
        Ok(())
    }
}

fn output_deadline(job: &crate::jobs::lifecycle::Job) -> Result<MonotonicDeadline> {
    job.deadline()
        .and_then(|end| bounded_io::cutoff_for(end).ok())
        .ok_or_else(|| refused(job.id(), "its shared output verification deadline expired"))
}

fn inspect_published(
    view: &PublishedView,
    deadline: MonotonicDeadline,
    content: Option<(PathBuf, u64)>,
) -> std::io::Result<()> {
    let view = view.clone();
    #[cfg(test)]
    let stall = bounded_io::stalls::take(bounded_io::stalls::Point::OutputProbe);
    bounded_io::read_before(deadline, move || {
        #[cfg(test)]
        bounded_io::stalls::hold(stall);
        let fd = pinned_view(&view)?;
        if let Some((logical, bytes)) = content
            && super::fingerprint::hash_entered(&fd, &logical, bytes, deadline)? != view.content
        {
            return Err(std::io::Error::other(
                "the retired reader's shared output digest changed",
            ));
        }
        Ok(())
    })
}

fn pinned_view(view: &PublishedView) -> std::io::Result<OwnedFd> {
    let parent = view.path.parent().ok_or(rustix::io::Errno::INVAL)?;
    fast_gate_process::sandbox::ViewRoot::verify_parent(parent)?;
    let fd = backing::open(&view.path).map_err(std::io::Error::other)?;
    verify_provider_fd(&fd, view.identity)?;
    Ok(fd)
}

fn verify_provider_fd(fd: impl AsFd, expected: RootIdentity) -> std::io::Result<()> {
    let actual = RootIdentity::read(&fd)?;
    let flags = fs::fstatvfs(&fd)?.f_flag;
    let required = StatVfsMountFlags::RDONLY | StatVfsMountFlags::NODEV | StatVfsMountFlags::NOSUID;
    if actual != expected || !flags.contains(required) {
        return Err(std::io::Error::other(
            "the published output provider changed identity or became writable",
        ));
    }
    crate::lanes::without_submounts(fd)
}

pub(crate) struct PreparedOutput {
    pub(crate) peak: u64,
    pub(crate) provider_ram: u64,
    pub(crate) commit: OutputCommit,
}

impl Store {
    pub(crate) fn prepare_output_publication(
        &self,
        writer: &super::OutputWriter,
        registration: &Registration,
        source: &crate::lanes::SourceGrant<'_>,
    ) -> Result<PreparedOutput> {
        let run = &registration.run;
        let record = self
            .output_claim(run)?
            .filter(|record| record.id == writer.id && boot_id().ok() == Some(record.boot.as_str()))
            .ok_or_else(|| refused(run, "the shared output's measured record is missing"))?;
        let Phase::Protecting {
            allocation,
            root,
            control,
            peak,
            seal,
            ..
        } = record.phase
        else {
            return Err(refused(run, "the producer has no final measurement"));
        };
        let provider_ram = source
            .retained_bytes()
            .filter(|bytes| *bytes <= record.manifest.provider_ram)
            .and_then(|bytes| bytes.checked_mul(super::provider::PROVIDER_COPIES))
            .ok_or_else(|| refused(run, "the protected provider exceeds its allowance"))?;
        if allocation.producer != *registration
            || source.registration() != registration
            || !source.owns_output_journal(control, registration)
            || allocation.path() != writer.path
        {
            return Err(refused(
                run,
                "the protected provider exceeds its allowance or belongs to another grant",
            ));
        }
        let (_, job) = self
            .granted_job(registration)?
            .ok_or_else(|| refused(run, "its producer grant is missing"))?;
        let deadline = output_deadline(&job)?;
        let path = source.output_provider_path().to_owned();
        let parent = Path::new(super::provider::NAME).join(super::provider::PAYLOAD);
        let external = if path.parent() == Some(writer.path.join(&parent).as_path()) {
            None
        } else {
            let views = fast_gate_process::sandbox::ViewRoot::claim()
                .map_err(|why| refused(run, &why.to_string()))?;
            if path.parent() != Some(views.path()) {
                return Err(refused(
                    run,
                    "the protected mount must use the isolated source-view root",
                ));
            }
            Some(views)
        };
        let view = PublishedView {
            path,
            identity: source.provider_root(),
            digest: source.manifest_digest(),
            content: seal,
        };
        let probe = ProducerProbe {
            fd: writer.fd.clone(),
            backing: writer.path.clone(),
            root,
            view,
            external,
            logical: record.manifest.logical_root,
            cap: record.manifest.cap.bytes(),
        };
        let (view, combined) = probe.inspect(deadline).map_err(|error| {
            refused(
                run,
                &format!("its output publication could not be verified: {error}"),
            )
        })?;
        if combined > record.manifest.cap.bytes() {
            return Err(refused(
                run,
                "the staged output and provider setup exceeded their allocated budget",
            ));
        }
        Ok(PreparedOutput {
            peak: peak.max(combined),
            provider_ram,
            commit: OutputCommit {
                id: record.id,
                producer: registration.clone(),
                view,
            },
        })
    }
}

/// Own all inputs to the probe so no FUSE operation needs to run on the producer's caller.
struct ProducerProbe {
    fd: Arc<OwnedFd>,
    backing: PathBuf,
    root: RootIdentity,
    view: PublishedView,
    external: Option<fast_gate_process::sandbox::ViewRoot>,
    logical: PathBuf,
    cap: u64,
}

impl ProducerProbe {
    fn inspect(self, deadline: MonotonicDeadline) -> std::io::Result<(PublishedView, u64)> {
        #[cfg(test)]
        let stall = bounded_io::stalls::take(bounded_io::stalls::Point::ProducerProbe);
        bounded_io::read_before(deadline, move || {
            #[cfg(test)]
            bounded_io::stalls::hold(stall);
            self.inspect_now(deadline)
        })
    }

    fn inspect_now(self, deadline: MonotonicDeadline) -> std::io::Result<(PublishedView, u64)> {
        let fd = &*self.fd;
        let (view_parent, view_base) = self
            .external
            .as_ref()
            .map_or((fd.as_fd(), self.backing.as_path()), |root| {
                (root.as_fd(), root.path())
            });
        let provider = self
            .view
            .path
            .strip_prefix(view_base)
            .map_err(std::io::Error::other)?;
        if RootIdentity::durable(fd)? != self.root {
            return Err(std::io::Error::other(
                "its output directory changed identity",
            ));
        }
        let provider = fs::openat2(
            view_parent,
            provider,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
        )?;
        verify_provider_fd(&provider, self.view.identity)?;
        let current = std::fs::read_link(format!("/proc/self/fd/{}", provider.as_raw_fd()))?;
        if current != self.view.path {
            return Err(std::io::Error::other("the shared output provider moved"));
        }
        let hash = |root| super::fingerprint::hash_entered(root, &self.logical, self.cap, deadline);
        if hash(fd)? != self.view.content {
            return Err(std::io::Error::other(
                "the writer's shared output changed after retirement",
            ));
        }
        if hash(&provider)? != self.view.content {
            return Err(std::io::Error::other(
                "its output provider differs from the retired writer",
            ));
        }
        let combined = super::measure::allocated_now(
            fd,
            self.backing,
            self.cap,
            Some((self.view.path.clone(), self.view.identity)),
            deadline,
        )?;
        Ok((self.view, combined))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bounded_io::stalls::{self, Point};
    use std::time::Duration;

    #[test]
    fn a_stalled_first_producer_probe_cannot_authorize_publication() {
        let dir = tempfile::tempdir().unwrap();
        let fd = Arc::new(backing::open(dir.path()).unwrap());
        let root = RootIdentity::durable(&*fd).unwrap();
        let view = PublishedView {
            path: dir.path().join(".fastgate-provider/payload/provider"),
            identity: root,
            digest: [0; 32],
            content: [0; 32],
        };
        let probe = ProducerProbe {
            external: None,
            fd,
            backing: dir.path().into(),
            root,
            view,
            logical: "output".into(),
            cap: 100,
        };
        let (result, held) = stalls::with(Point::ProducerProbe, || {
            probe.inspect(MonotonicDeadline::after(Duration::from_millis(500)).unwrap())
        });
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert!(dir.path().is_dir());
        held.release();
    }

    #[test]
    fn a_stalled_provider_identity_stops_the_retirement_check_at_its_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let root = RootIdentity::read(backing::open(dir.path()).unwrap()).unwrap();
        let view = PublishedView {
            path: dir.path().to_owned(),
            identity: root,
            digest: [0; 32],
            content: [0; 32],
        };
        let (result, held) = stalls::with(Point::OutputProbe, || {
            inspect_published(
                &view,
                MonotonicDeadline::after(Duration::from_millis(300)).unwrap(),
                Some(("output".into(), 100)),
            )
        });
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert!(view.path.is_dir());
        held.release();
    }
}
