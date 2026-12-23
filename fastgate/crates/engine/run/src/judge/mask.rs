//! A decided verdict as people see it: every case ID, output, message and diagnostic with secrets
//! hidden. Masking comes after the verdict, because two cases whose IDs differ only in a secret
//! must never meet as one. When their shown IDs would meet, each gets its place among them, ` #1`,
//! ` #2`, in the order of their private IDs, so the history keeps one row per case and no secret.

use crate::case::CaseId;
use crate::verdict::Verdict;
use fastgate_diag::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};

/// `v` with `redact` applied to everything it shows.
pub fn shown(
    mut v: Verdict,
    redact: &dyn Fn(&str) -> String,
    key: &dyn Fn(&str) -> Option<String>,
) -> Verdict {
    let ids = shown_ids(v.cases.iter().map(|c| &c.result.id), redact);
    for (c, id) in v.cases.iter_mut().zip(ids) {
        c.case_key = key(&c.result.id.0);
        c.result.id = id;
        c.result.output = redact(&c.result.output);
        c.result.message = c.result.message.as_deref().map(redact);
    }
    for id in &mut v.skipped {
        id.0 = redact(&id.0);
    }
    for d in &mut v.diagnostics {
        mask_diagnostic(d, redact);
    }
    v
}

/// `d` with `redact` applied to its cause, its tool's words, place, notes and next command.
pub fn mask_diagnostic(d: &mut Diagnostic, redact: &dyn Fn(&str) -> String) {
    d.cause = redact(&d.cause);
    d.tool_error = d.tool_error.as_deref().map(redact);
    if let Some(place) = &mut d.location
        && let Some(file) = place.file.to_str()
    {
        place.file = redact(file).into();
    }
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
    let mut reserved: BTreeSet<String> = masked.iter().cloned().collect();
    let mut display = BTreeMap::new();
    for (masked, mut group) in meeting {
        group.sort();
        if let [id] = group.as_slice() {
            display.insert(*id, CaseId(masked.to_owned()));
            continue;
        }
        let mut suffix = 1;
        for id in group {
            loop {
                let candidate = format!("{masked} #{suffix}");
                suffix += 1;
                if reserved.insert(candidate.clone()) {
                    display.insert(id, CaseId(candidate));
                    break;
                }
            }
        }
    }
    ids.iter().map(|id| display[id].clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::{Location, codes::run::TARGET_FAILED};

    #[test]
    fn a_diagnostic_shows_no_secret_in_any_of_its_parts() {
        let mut said = Diagnostic::error(&TARGET_FAILED, "no key")
            .at(Location::file("src/key.rs").at(1, 2))
            .note("key")
            .next("cat key");
        said.tool_error = Some("a key".into());
        mask_diagnostic(&mut said, &|s| s.replace("key", "*"));
        assert!(
            !format!("{said:?}").replace("key: None", "").contains("key"),
            "{said:?}"
        );
        assert_eq!(said.location, Some(Location::file("src/*.rs").at(1, 2)));
    }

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
