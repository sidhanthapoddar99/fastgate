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

impl RunInputs {
    pub fn to_handoff(&self, base_files: &Arc<Files>, target: &str) -> Option<RunInputsHandoff> {
        let whole = match &self.whole {
            Some(whole) => Some(whole.to_handoff(base_files, target)?),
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
        target: &str,
        place: &Place<'_>,
        project: &ProjectFile,
        until: Instant,
    ) -> Option<Self> {
        let whole = match handoff.whole {
            Some(whole) => Some(Whole::from_handoff(
                whole, base_files, target, place, project, until,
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
        })
    }
}
