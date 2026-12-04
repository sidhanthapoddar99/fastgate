//! Native cache notes keep the validation lane and timing beside the decision.

use super::{Cache, Decision, Unit};
use crate::commands::native_check::shadow;
use serde::Serialize;

#[derive(Serialize)]
pub(in crate::commands::native_check) struct Note {
    pub target: String,
    pub decision: Decision,
    pub why: String,
    pub lane: String,
    pub validate_ms: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub cross_checkout_credits: usize,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<shadow::Note>,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

impl Cache<'_> {
    pub(super) fn note(&mut self, unit: &Unit, decision: Decision, why: String) {
        self.batch.notes.push(Note {
            target: unit.name.clone(),
            decision,
            why: self.redactor.apply(&why),
            lane: "operational, legacy".into(),
            validate_ms: self.validation.as_millis().try_into().unwrap_or(u64::MAX),
            cross_checkout_credits: 0,
            shadow: None,
        });
    }

    pub(in crate::commands::native_check) fn tree_note(&mut self, mut note: Note) {
        note.why = self.redactor.apply(&note.why);
        self.batch.notes.push(note);
    }

    pub(in crate::commands::native_check) fn tree_settled(
        &mut self,
        unit: &str,
        verdict: &str,
        why: &str,
    ) {
        if let Some(note) = self.batch.notes.iter_mut().find(|note| note.target == unit) {
            note.why
                .push_str(&self.redactor.apply(&format!(". {verdict}: {why}")));
        }
    }
}
