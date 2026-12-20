//! Share the projection onto an input set within one listing only. A
//! confirmation gets a new listing, even when its Files index is unchanged.

use super::{Ignored, Kept, Listing, Request, refusal};
use crate::{Unkeyable, declared::RunInputs, input::InputStamp, outputs::Outputs};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

type Cell = Arc<OnceLock<Result<Arc<RunInputs>, Unkeyable>>>;

#[derive(Default)]
pub(super) struct Projections(Mutex<Vec<(Key, Cell)>>);

struct Key {
    ignored: Arc<Ignored>,
    kept: Arc<Kept>,
    boundary: Option<String>,
    reach_all: bool,
    sources: BTreeSet<PathBuf>,
    stamps: Vec<InputStamp>,
}

impl Key {
    fn same(&self, other: &Self) -> bool {
        // The ignored cell already distinguishes every read, rewrite,
        // output root, package folder and tool filter of this listing.
        Arc::ptr_eq(&self.ignored, &other.ignored)
            && self.boundary == other.boundary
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
        let whole = inputs
            .whole()
            .ok_or_else(|| refusal("missing checkout inventory"))?;
        let boundary = sources
            .map(|_| super::boundary(request, target))
            .transpose()?;
        let key = Key {
            ignored: Arc::clone(&whole.ignored),
            kept: Arc::clone(&whole.kept),
            boundary,
            reach_all: request.around.reach_all,
            sources: sources.cloned().unwrap_or_default(),
            stamps: inputs.stamps().to_vec(),
        };
        let cell = {
            let mut cells = self
                .whole
                .projections
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match cells.iter().find(|(known, _)| known.same(&key)) {
                Some((_, cell)) => Arc::clone(cell),
                None => {
                    let cell = Cell::default();
                    cells.push((key, Arc::clone(&cell)));
                    cell
                }
            }
        };
        cell.get_or_init(|| {
            fastgate_base::trace::record_input_snapshot();
            let _timer = fastgate_base::trace::target_span("cache_project_inputs", target);
            match sources {
                Some(paths) => inputs.scope_with_sources(request, target, outputs, paths)?,
                None => inputs.scope_to_checkout(request, self, outputs)?,
            }
            Ok(Arc::new(inputs))
        })
        .clone()
    }
}
