//! The sealed staging assignment of an exact queue job.

use crate::frame::spec::Failure;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_queue::Lease;
use fast_gate_queue::jobs::output::{GenerationId, OutputRole, OutputView};
use fast_gate_run::session::Staging;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case", deny_unknown_fields)]
pub enum Assignment {
    Produce {
        generation: GenerationId,
        steps: Vec<String>,
    },
    Read {
        generation: GenerationId,
        completed: BTreeSet<String>,
    },
}

impl Assignment {
    pub fn enter(&self, lease: &Lease) -> Result<Entered<'_>, Failure> {
        let (generation, role) = match self {
            Self::Produce { generation, .. } => (generation, OutputRole::Producer),
            Self::Read { generation, .. } => (generation, OutputRole::Reader),
        };
        let view = lease.verify_output_view(generation, role)?;
        let lookup = serde_json::to_string(generation).map_err(|_| {
            Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "the verified output generation cannot be serialised",
            )
        })?;
        Ok(Entered {
            assignment: self,
            view,
            lookup,
        })
    }
}

pub struct Entered<'a> {
    assignment: &'a Assignment,
    view: OutputView,
    lookup: String,
}

impl Entered<'_> {
    pub fn assignment(&self) -> Staging<'_> {
        let path = self.view.root();
        let lookup = &self.lookup;
        match self.assignment {
            Assignment::Produce { steps, .. } => Staging::Produce {
                path,
                lookup,
                steps,
            },
            Assignment::Read { completed, .. } => Staging::Read {
                path,
                lookup,
                completed,
            },
        }
    }
}
