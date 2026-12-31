//! Files the coordinator hands its workers. They go when [`Handoff`] drops, whatever ends the run.

use fastgate_run::verdict_cache;
use std::collections::BTreeSet;

/// The files that the coordinator's look hands its workers. They go when this drops, whatever ends
/// the run.
pub(in crate::commands::run::machine::jobs::parallel) struct Handoff {
    /// What `cargo metadata` answered.
    pub(super) metadata: Option<verdict_cache::Handed>,
    /// The looks at the targets and at the checkout. They serve the first workers alone, because
    /// those may change a file.
    pub(super) looks: Option<verdict_cache::Handed>,
    /// Raw listing of ignored folders. Serves every worker of the run, because each folder is
    /// checked against its change time before use.
    pub(super) watch_listing: Option<verdict_cache::Handed>,
}

/// Sealed files chosen for one worker leaf.
#[derive(Default)]
pub(in crate::commands::run::machine::jobs::parallel) struct LeafSeals {
    pub(in crate::commands::run::machine::jobs::parallel) shared_metadata:
        Option<verdict_cache::SealedFile>,
    pub(in crate::commands::run::machine::jobs::parallel) before_handoff:
        Option<verdict_cache::SealedFile>,
    pub(in crate::commands::run::machine::jobs::parallel) watch_listing:
        Option<verdict_cache::SealedFile>,
}

impl Handoff {
    /// What `verdicts` hands the workers of `recipients` under `lease`. On any failure a worker
    /// asks and looks for itself.
    pub(super) fn export(
        lease: &fastgate_queue::Lease,
        verdicts: &verdict_cache::Run<'_>,
        recipients: &BTreeSet<String>,
        watch_recipients: &BTreeSet<String>,
    ) -> Option<Self> {
        if recipients.is_empty() && watch_recipients.is_empty() {
            return None;
        }
        let metadata = (!recipients.is_empty())
            .then(|| verdicts.shared_metadata())
            .filter(|shared| !shared.is_empty())
            .and_then(|shared| write_shared_metadata(lease, &shared));
        let looks = (!recipients.is_empty())
            .then(|| verdicts.before_handoff_for(|name| recipients.contains(name)))
            .flatten()
            .and_then(|looks| write_before_handoff(lease, &looks));
        let watch_listing = (!watch_recipients.is_empty())
            .then(|| verdicts.watch_listing_for(|name| watch_recipients.contains(name)))
            .flatten()
            .and_then(|listing| write_watch_listing(lease, &listing));
        Some(Self {
            metadata,
            looks,
            watch_listing,
        })
    }

    /// The sealed files a worker receives: `looks` only on the first wave, `metadata` for
    /// handoff-accepting targets, and `watch_listing` for every wave and every worker.
    pub(in crate::commands::run::machine::jobs::parallel) fn seals_for(
        &self,
        accepts: bool,
        first_wave: bool,
    ) -> LeafSeals {
        let seal = |file: Option<&verdict_cache::Handed>| file.map(|file| file.seal.clone());
        LeafSeals {
            shared_metadata: accepts.then(|| seal(self.metadata.as_ref())).flatten(),
            before_handoff: (accepts && first_wave)
                .then(|| seal(self.looks.as_ref()))
                .flatten(),
            watch_listing: seal(self.watch_listing.as_ref()),
        }
    }
}

fn write_shared_metadata(
    lease: &fastgate_queue::Lease,
    shared: &verdict_cache::SharedMetadata,
) -> Option<verdict_cache::Handed> {
    let _span = fastgate_base::trace::span("cache_export_metadata");
    let mut writer =
        fastgate_base::bounded_io::BoundedWriter::new(verdict_cache::SharedMetadata::MAX_BYTES, 0);
    serde_json::to_writer(&mut writer, shared).ok()?;
    verdict_cache::Handed::write(lease.hand_over().ok()?, &writer.buf).ok()
}

fn write_before_handoff(
    lease: &fastgate_queue::Lease,
    handoff: &verdict_cache::BeforeHandoff,
) -> Option<verdict_cache::Handed> {
    let _span = fastgate_base::trace::span("cache_export_before");
    verdict_cache::Handed::write(lease.hand_over().ok()?, &handoff.to_bytes()?).ok()
}

fn write_watch_listing(
    lease: &fastgate_queue::Lease,
    listing: &verdict_cache::WatchListing,
) -> Option<verdict_cache::Handed> {
    let _span = fastgate_base::trace::span("cache_export_watch_listing");
    verdict_cache::Handed::write(lease.hand_over().ok()?, &listing.to_bytes()?).ok()
}

#[cfg(test)]
mod tests {
    use super::Handoff;
    use fastgate_run::verdict_cache::Handed;

    fn handed(bytes: &[u8]) -> Handed {
        Handed::write(tempfile::NamedTempFile::new().unwrap(), bytes).unwrap()
    }

    #[test]
    fn later_wave_leaf_gets_watch_listing_seal_without_before_handoff() {
        let handoff = Handoff {
            metadata: Some(handed(b"meta")),
            looks: Some(handed(b"looks")),
            watch_listing: Some(handed(b"listing")),
        };
        let expected_listing = handoff.watch_listing.as_ref().unwrap().seal.clone();

        let first_wave = handoff.seals_for(true, true);
        assert!(first_wave.shared_metadata.is_some());
        assert!(first_wave.before_handoff.is_some());
        assert_eq!(first_wave.watch_listing.as_ref(), Some(&expected_listing));

        let later_wave = handoff.seals_for(true, false);
        assert!(later_wave.shared_metadata.is_some());
        assert!(later_wave.before_handoff.is_none());
        assert_eq!(later_wave.watch_listing.as_ref(), Some(&expected_listing));

        let non_accepting = handoff.seals_for(false, false);
        assert!(non_accepting.shared_metadata.is_none());
        assert!(non_accepting.before_handoff.is_none());
        assert_eq!(
            non_accepting.watch_listing.as_ref(),
            Some(&expected_listing)
        );
    }
}
