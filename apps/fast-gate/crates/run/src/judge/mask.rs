//! A decided verdict as people see it: every case ID, output, message and diagnostic with secrets
//! hidden. Masking comes after the verdict, because two cases whose IDs differ only in a secret
//! must never meet as one. When their shown IDs would meet, each gets its place among them, ` #1`,
//! ` #2`, in the order of their private IDs, so the history keeps one row per case and no secret.

use crate::case::CaseId;
use crate::verdict::Verdict;
use fast_gate_diag::Diagnostic;
use std::collections::BTreeMap;

/// `v` with `redact` applied to everything it shows.
pub fn shown(mut v: Verdict, redact: &dyn Fn(&str) -> String) -> Verdict {
    let ids = shown_ids(v.cases.iter().map(|c| &c.result.id), redact);
    for (c, id) in v.cases.iter_mut().zip(ids) {
        c.result.id = id;
        c.result.output = redact(&c.result.output);
        c.result.message = c.result.message.as_deref().map(redact);
    }
    for d in &mut v.diagnostics {
        mask_diagnostic(d, redact);
    }
    v
}

/// `d` with `redact` applied to its cause, notes and next command.
pub fn mask_diagnostic(d: &mut Diagnostic, redact: &dyn Fn(&str) -> String) {
    d.cause = redact(&d.cause);
    for n in &mut d.notes {
        *n = redact(n);
    }
    d.next = d.next.as_deref().map(redact);
}

/// The shown ID of each private ID, in order: masked, and numbered where masked IDs meet.
fn shown_ids<'a>(
    ids: impl Iterator<Item = &'a CaseId>,
    redact: &dyn Fn(&str) -> String,
) -> Vec<CaseId> {
    let ids: Vec<&CaseId> = ids.collect();
    let masked: Vec<String> = ids.iter().map(|id| redact(&id.0)).collect();
    let mut meeting: BTreeMap<&str, Vec<&CaseId>> = BTreeMap::new();
    for (id, m) in ids.iter().zip(&masked) {
        let group = meeting.entry(m.as_str()).or_default();
        if !group.contains(id) {
            group.push(id);
        }
    }
    for group in meeting.values_mut() {
        group.sort();
    }
    ids.iter()
        .zip(&masked)
        .map(|(id, m)| match &meeting[m.as_str()][..] {
            [_] => CaseId(m.clone()),
            group => {
                let place = group.iter().position(|g| g == id).unwrap_or(0) + 1;
                CaseId(format!("{m} #{place}"))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_that_meet_once_masked_stay_apart_and_keep_their_order() {
        let redact = |s: &str| {
            s.replace("alpha", "[redacted]")
                .replace("beta", "[redacted]")
        };
        let ids = [
            CaseId("t beta".into()),
            CaseId("t alpha".into()),
            CaseId("t plain".into()),
        ];
        let shown: Vec<String> = shown_ids(ids.iter(), &redact)
            .into_iter()
            .map(|c| c.0)
            .collect();
        assert_eq!(shown, ["t [redacted] #2", "t [redacted] #1", "t plain"]);
    }
}
