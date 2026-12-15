//! Why the tests that passed kept no pass: which part of each key changed while they ran, and
//! which files of their working folders, so a person can find the test that writes there.

use fastgate_reuse::program::{Facts, Files};
use std::collections::BTreeMap;

/// The most files a line names before it counts the rest.
const SHOWN: usize = 8;

/// The log lines for tests whose key differs after the run: how many, by the parts that changed,
/// then each working folder that changed, with its files. None when no key changed.
pub(super) fn lines<'a>(
    pairs: impl Iterator<Item = (&'a Facts, &'a Facts)>,
    before: &BTreeMap<String, Files>,
    after: &BTreeMap<String, Files>,
) -> Vec<String> {
    let mut parts = BTreeMap::<&str, usize>::new();
    let mut count = 0;
    for (old, new) in pairs {
        let changed = new.changed_from(old);
        if changed.is_empty() {
            continue;
        }
        count += 1;
        changed
            .into_iter()
            .for_each(|part| *parts.entry(part).or_default() += 1);
    }
    if count == 0 {
        return Vec::new();
    }
    let parts: Vec<String> = parts
        .iter()
        .map(|(part, n)| format!("{part} ({n})"))
        .collect();
    let mut lines = vec![format!(
        "kept no pass of {count} test(s) whose key changed while they ran: {}",
        parts.join(", ")
    )];
    for (name, files) in after {
        let Some(old) = before.get(name).filter(|old| *old != files) else {
            continue;
        };
        let changed = files.changed_from(old);
        let mut shown = changed
            .iter()
            .take(SHOWN)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if changed.len() > SHOWN {
            shown.push_str(&format!(" and {} more", changed.len() - SHOWN));
        }
        lines.push(format!("{name} changed while the tests ran: {shown}"));
    }
    lines
}
