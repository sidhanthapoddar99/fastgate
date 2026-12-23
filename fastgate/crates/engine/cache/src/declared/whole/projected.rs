//! Share the projection onto an input set within one listing only. A
//! confirmation gets a new listing, even when its Files index is unchanged.

use super::{Ignored, Kept, Listing, Request, once::Once};
use crate::{Unkeyable, declared::RunInputs, input::InputStamp, outputs::Outputs};
use fastgate_workspace::select::Leads;
use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

pub(super) type Projections = Once<Key, Result<Arc<RunInputs>, Unkeyable>>;

pub(super) struct Key {
    ignored: Arc<Ignored>,
    kept: Arc<Kept>,
    target: String,
    /// The target's boundary, unless the whole checkout counts.
    boundary: Option<String>,
    reach_all: bool,
    sources: BTreeSet<PathBuf>,
    stamps: Vec<InputStamp>,
}

impl Key {
    fn same(&self, other: &Self, leads: &Leads) -> bool {
        // Targets of one boundary count the same files there. A rule can lead to one of them only.
        // In the whole checkout a path of a database can still name what a tool makes.
        let led = match self.boundary {
            Some(_) => leads.alike(&self.target, &other.target),
            None => leads.listed(&self.target).eq(leads.listed(&other.target)),
        };
        // The ignored cell already distinguishes every read, rewrite,
        // output root, package folder and tool filter of this listing.
        Arc::ptr_eq(&self.ignored, &other.ignored)
            && self.boundary == other.boundary
            && led
            && self.reach_all == other.reach_all
            && self.sources == other.sources
            && (Arc::ptr_eq(&self.kept, &other.kept) || self.kept.without() == other.kept.without())
            && self.stamps == other.stamps
            && self
                .stamps
                .iter()
                .zip(&other.stamps)
                .all(|(a, b)| a.same_observation(b))
    }
}

impl Listing<'_> {
    /// Finalize the checkout portion of a verdict. Only a computed launch
    /// uses the whole checkout. Other launches keep their boundary and sources.
    pub fn project_inputs(
        &self,
        mut inputs: RunInputs,
        request: &Request<'_>,
        target: &str,
        outputs: &Outputs,
        sources: Option<&BTreeSet<PathBuf>>,
    ) -> Result<Arc<RunInputs>, Unkeyable> {
        let whole = inputs.whole();
        let boundary = sources
            .map(|_| super::boundary(request, target))
            .transpose()?;
        let key = Key {
            ignored: Arc::clone(&whole.ignored),
            kept: Arc::clone(&whole.kept),
            target: target.to_owned(),
            boundary,
            reach_all: request.around.reach_all,
            sources: sources.cloned().unwrap_or_default(),
            stamps: inputs.stamps().to_vec(),
        };
        let same = |known: &Key, key: &Key| known.same(key, request.compiled.leads());
        self.whole.projections.get(key, same, |_| {
            fastgate_base::trace::record_input_snapshot();
            let _timer = fastgate_base::trace::target_span("cache_project_inputs", target);
            match sources {
                Some(paths) => inputs.scope_with_sources(request, target, outputs, paths)?,
                None => inputs.scope_to_checkout(request, self, outputs)?,
            }
            Ok(Arc::new(inputs))
        })
    }
}
