//! `[gate] without`: the rungs a project leaves empty on purpose, checked against its units.

use crate::config::de::Sourced;
use crate::config::keys::gate::GateRung;
use crate::select::Model;
use fastgate_diag::{Diagnostic, codes};

/// The rungs `[gate] without` names, each once. A listed rung that has a unit is a fault, because
/// the gate would then run a unit the project says it does not have.
pub(super) fn without(
    listed: &[Sourced<GateRung>],
    model: &Model,
    faults: &mut Vec<Diagnostic>,
) -> Vec<GateRung> {
    let mut rungs = Vec::new();
    for entry in listed {
        let rung = entry.value;
        let unit = model
            .targets
            .iter()
            .find(|(_, target)| rung.units().contains(&target.rung));
        if let Some((name, _)) = unit {
            faults.push(entry.diagnostic(
                &codes::config::BAD_VALUE,
                format!(
                    "`gate.without` names {}, but the target `{name}` is a {} unit; remove one of the two",
                    rung.name(),
                    rung.name()
                ),
            ));
        }
        if !rungs.contains(&rung) {
            rungs.push(rung);
        }
    }
    rungs.sort();
    rungs
}
