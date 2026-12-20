//! Coordinator-to-worker handoff of [`RunInputs`] inside one run.

use super::whole::WholeHandoff;
use super::{Place, RunInputs, Whole};
use crate::files::Files;
use crate::input::{InputStamp, InputStampHandoff};
use fastgate_workspace::config::project::ProjectFile;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Instant;

/// Serializable [`RunInputs`] preserving intra-run observations for coordinator-to-worker handoff.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunInputsHandoff {
    stamps: Vec<InputStampHandoff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    whole: Option<WholeHandoff>,
}

impl RunInputsHandoff {
    /// Whether this target references the shared bundle-level full-checkout widened look (`""`).
    pub fn uses_checkout_wide(&self) -> bool {
        self.whole
            .as_ref()
            .is_some_and(WholeHandoff::uses_checkout_wide)
    }
}

impl RunInputs {
    pub fn to_handoff(
        &self,
        base_files: &Arc<Files>,
        target: &str,
        max_bytes: usize,
    ) -> Option<RunInputsHandoff> {
        let whole = match &self.whole {
            Some(whole) => Some(whole.to_handoff(base_files, target, max_bytes)?),
            None => None,
        };
        Some(RunInputsHandoff {
            stamps: self.stamps.iter().map(InputStamp::to_handoff).collect(),
            whole,
        })
    }

    pub fn from_handoff(
        handoff: RunInputsHandoff,
        base_files: &Arc<Files>,
        checkout_wide: Option<&Arc<Files>>,
        target: &str,
        place: &Place<'_>,
        project: &ProjectFile,
        until: Instant,
    ) -> Option<Self> {
        let whole = match handoff.whole {
            Some(whole) => Some(Whole::from_handoff(
                whole,
                base_files,
                checkout_wide,
                target,
                place,
                project,
                until,
            )?),
            None => None,
        };
        Some(Self {
            stamps: handoff
                .stamps
                .into_iter()
                .map(InputStamp::from_handoff)
                .collect(),
            whole,
            proof: Default::default(),
        })
    }
}
