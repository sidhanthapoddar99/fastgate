use super::{GenerationId, Phase, PublishedView, RootIdentity, Store, backing, boot_id, refused};
use crate::jobs::lifecycle::{Handoff, Phase as JobPhase};
use crate::jobs::output::{OutputRole, OutputView};
use crate::model::Registration;
use fast_gate_diag::Result;
use rustix::fs::{self, StatVfsMountFlags};

impl Store {
    pub(crate) fn verify_output_view(
        &self,
        registration: &Registration,
        generation: &GenerationId,
        role: OutputRole,
    ) -> Result<OutputView> {
        let a = self.admission()?;
        let run = &registration.run;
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
        let Some(ledger) = self.jobs().filter(|ledger| ledger.outputs_enabled()) else {
            return Ok(());
        };
        let Some((_, job)) = self.granted_job(registration)? else {
            return Ok(());
        };
        for output in ledger.output_records()?.into_iter().filter(|output| {
            output.id.invocation() == job.invocation()
                && output.manifest.consumers.contains(job.id())
        }) {
            let Phase::Published { view, .. } = output.phase else {
                return Err(refused(job.id(), "a shared output is no longer published"));
            };
            verify_published(&view, job.id())?;
            if matches!(check, InputCheck::Retirement) {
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
    pub(crate) provider_ram: u64,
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
        let provider_ram = source
            .retained_bytes()
            .filter(|bytes| *bytes <= record.manifest.provider_ram)
            .and_then(|bytes| bytes.checked_mul(super::provider::PROVIDER_COPIES))
            .ok_or_else(|| refused(run, "the protected provider exceeds its allowance"))?;
        if allocation.producer != *registration
            || source.registration() != registration
            || !source.owns_output_journal(control, registration)
            || allocation.path(run) != writer.path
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
            provider_ram,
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
