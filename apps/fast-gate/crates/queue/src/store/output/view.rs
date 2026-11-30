use super::{GenerationId, Phase, PublishedView, RootIdentity, Store, backing, boot_id, refused};
use crate::bounded_io::{self, Deadline};
use crate::jobs::lifecycle::{Handoff, Phase as JobPhase};
use crate::jobs::output::{OutputRole, OutputView};
use crate::model::Registration;
use fast_gate_diag::Result;
use rustix::fd::OwnedFd;
use rustix::fs::{self, StatVfsMountFlags};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Instant;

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
                backing::verify_bound(run, &record.boot, allocation, *root)?;
                Ok(OutputView::Producer {
                    generation: record.id,
                    root: allocation.path(run),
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
            digest: view.content,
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

fn output_deadline(job: &crate::jobs::lifecycle::Job) -> Result<Instant> {
    job.deadline()
        .map(|deadline| bounded_io::call_deadline().map_or(deadline, |bound| deadline.min(bound)))
        .ok_or_else(|| refused(job.id(), "its shared output verification deadline expired"))
}

fn inspect_published(
    view: &PublishedView,
    deadline: Instant,
    content: Option<(PathBuf, u64)>,
) -> std::io::Result<()> {
    let view = view.clone();
    #[cfg(test)]
    let stall = bounded_io::stalls::take(bounded_io::stalls::Point::OutputProbe);
    bounded_io::read_before(Deadline::Local(deadline), move || {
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
    let fd = backing::open(&view.path).map_err(std::io::Error::other)?;
    let actual = RootIdentity::read(&fd)?;
    let flags = fs::fstatvfs(&fd)?.f_flag;
    let required = StatVfsMountFlags::RDONLY | StatVfsMountFlags::NODEV | StatVfsMountFlags::NOSUID;
    if actual != view.identity || !flags.contains(required) {
        return Err(std::io::Error::other(
            "the published output provider changed identity or became writable",
        ));
    }
    Ok(fd)
}

pub(crate) struct PreparedOutput {
    pub(crate) peak: u64,
    id: GenerationId,
    view: PublishedView,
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
            ..
        } = record.phase
        else {
            return Err(refused(run, "the producer has no final measurement"));
        };
        if allocation.producer != *registration
            || source.registration() != registration
            || !source.owns_output_journal(control, registration)
            || allocation.path(run) != writer.path
            || source
                .retained_bytes()
                .is_none_or(|bytes| bytes > record.manifest.provider_ram)
        {
            return Err(refused(
                run,
                "the protected provider exceeds its allowance or belongs to another grant",
            ));
        }
        let mount = source
            .mount_request(std::num::NonZeroU64::MIN)
            .map_err(|error| {
                refused(
                    run,
                    &format!("its output mount could not be prepared: {error}"),
                )
            })?;
        let path = mount.provider().to_owned();
        let parent = writer
            .path
            .join(super::provider::NAME)
            .join(super::provider::PAYLOAD);
        if path.parent() != Some(parent.as_path()) {
            return Err(refused(
                run,
                "the protected mount must use the funded provider parent",
            ));
        }
        let fd = backing::open(&path)?;
        source.verify_current_namespace(&fd).map_err(|error| {
            refused(
                run,
                &format!("its protected output view could not be verified: {error}"),
            )
        })?;
        backing::verify_bound(run, &record.boot, &allocation, root)?;
        let content = super::fingerprint::matched_digest(
            writer.path.clone(),
            path.clone(),
            record.manifest.logical_root,
            record.manifest.cap.bytes(),
        )
        .map_err(|error| {
            refused(
                run,
                &format!("its staged output could not be verified: {error}"),
            )
        })?;
        backing::verify_bound(run, &record.boot, &allocation, root)?;
        let content = content.ok_or_else(|| {
            refused(
                run,
                "the protected view differs from the retired writer's output",
            )
        })?;
        let view = PublishedView {
            path,
            identity: source.provider_root(),
            digest: source.manifest_digest(),
            content,
        };
        let (_, job) = self
            .granted_job(registration)?
            .ok_or_else(|| refused(run, "its producer grant is missing"))?;
        inspect_published(&view, output_deadline(&job)?, None).map_err(|error| {
            refused(
                run,
                &format!("its output provider could not be verified: {error}"),
            )
        })?;
        let combined = super::measure::allocated_with_provider(
            &writer.path,
            root,
            record.manifest.cap.bytes(),
            Some((view.path.clone(), view.identity)),
        )
        .map_err(|error| {
            refused(
                run,
                &format!("its provider backing size could not be verified: {error}"),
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
            id: record.id,
            view,
        })
    }

    pub(crate) fn publish_prepared_output(
        &self,
        registration: &Registration,
        prepared: PreparedOutput,
    ) -> Result<()> {
        let a = self.admission()?;
        let run = &registration.run;
        let ledger = self
            .jobs()
            .ok_or_else(|| refused(run, "the output ledger is not active"))?;
        let job = ledger.read_job(&a, run, prepared.id.invocation())?;
        let exact = self
            .read_lease(&self.lease_path(run))?
            .is_some_and(|lease| lease.ticket.registration() == *registration);
        if !exact || job.result() != Some(&crate::jobs::lifecycle::Verdict::Pass) {
            return Err(refused(
                run,
                "its output has no exact verified producer pass",
            ));
        }
        self.change_output(
            &a,
            &prepared.id,
            super::Move::Publish(registration.clone(), prepared.view),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bounded_io::stalls::{self, Point};
    use std::time::Duration;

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
                Instant::now() + Duration::from_millis(300),
                Some(("output".into(), 100)),
            )
        });
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert!(view.path.is_dir());
        held.release();
    }
}
