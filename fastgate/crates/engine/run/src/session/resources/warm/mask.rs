//! Only an in-memory mask from the current probe can protect a copy.
//! A peer may refresh the generation while earlier borrowers still run.
use super::{Claimed, Entry, Pin, ResourceFault, ResourceGrant, Workers, cleanup};
use crate::process::redact::Redactor;
use fastgate_store::Area;
use std::sync::Arc;

const REVISION: &str = "probe-revision";

#[derive(Clone)]
pub(in crate::session::resources) enum Mask {
    Known(Arc<Published>),
    Unknown,
}

pub(in crate::session::resources) struct Published {
    folder: Claimed,
    revision: Option<Vec<u8>>,
    secrets: Redactor,
}

fn folder(grant: &dyn ResourceGrant, entry: &Entry) -> Result<Claimed, String> {
    Pin::for_service(entry)?.prepared_folder(&Area::Resources.path(grant.home()))
}

impl Mask {
    // The generation lock serializes probes. Invalidate earlier masks
    // before this probe can run, including when the caller is killed.
    pub(super) fn begin_probe(
        grant: &dyn ResourceGrant,
        entry: &Entry,
    ) -> Result<Option<Self>, String> {
        let parent = folder(grant, entry)?;
        let unknown = cleanup::may_have_published(&parent)?;
        let id = fastgate_base::RunId::generate();
        parent.replace(REVISION, id.as_str().as_bytes())?;
        Ok(unknown.then_some(Self::Unknown))
    }

    pub(super) fn capture(
        grant: &dyn ResourceGrant,
        entry: &Entry,
        workers: &Workers,
    ) -> Result<Self, String> {
        if !workers.generations.is_empty() {
            return Ok(Self::Unknown);
        }
        let folder = folder(grant, entry)?;
        let revision = folder.read_bounded(REVISION, 128)?;
        Ok(Self::Known(Arc::new(Published {
            folder,
            revision,
            secrets: workers.published.take(),
        })))
    }

    pub(in crate::session::resources) fn protect(&self, why: ResourceFault) -> ResourceFault {
        if let Self::Known(known) = self
            && known
                .folder
                .read_bounded(REVISION, 128)
                .is_ok_and(|revision| revision == known.revision)
        {
            return why.hide(&known.secrets);
        }
        why.withheld(cleanup::WITHHELD)
    }
}
