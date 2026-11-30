use super::{GenerationId, Phase, PublishedView, RootIdentity, Store, backing, boot_id, refused};
use crate::jobs::lifecycle::{Handoff, Phase as JobPhase};
use crate::jobs::output::{OutputRole, OutputView};
use crate::model::Registration;
use fast_gate_diag::Result;
use rustix::fs::{self, StatVfsMountFlags};
use serde::{Deserialize, Serialize};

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
                verify_published(view, run)?;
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
            verify_published(&view, job.id())?;
            if matches!(check, InputCheck::Retirement) {
                if !launch.output_reads.contains(&OutputRead::new(id, &view)) {
                    return Err(refused(run, "its exact shared output view was not entered"));
                }
                let actual = super::fingerprint::published_digest(
                    view.path,
                    output.manifest.logical_root,
                    output.manifest.cap.bytes(),
                )
                .map_err(|error| {
                    refused(
                        job.id(),
                        &format!(
                            "the retired reader's shared output could not be verified: {error}"
                        ),
                    )
                })?;
                if actual != view.content {
                    return Err(refused(
                        job.id(),
                        "the retired reader's shared output digest changed",
                    ));
                }
            }
        }
        Ok(())
    }
}

pub(super) fn verify_published(view: &PublishedView, run: &crate::RunId) -> Result<()> {
    let fd = backing::open(&view.path)?;
    let failure =
        |error: rustix::io::Errno| crate::store::io(&view.path, "verified", &error.into());
    let actual = RootIdentity::read(&fd).map_err(failure)?;
    let flags = fs::fstatvfs(&fd).map_err(failure)?.f_flag;
    let required = StatVfsMountFlags::RDONLY | StatVfsMountFlags::NODEV | StatVfsMountFlags::NOSUID;
    if actual != view.identity || !flags.contains(required) {
        return Err(refused(
            run,
            "the published output provider changed identity or became writable",
        ));
    }
    Ok(())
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
        verify_published(&view, run)?;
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
