//! The cases that were not green, as the report of a run names them.

use super::Ended;
use crate::runview::rows;
use fastgate_run::verdict::TargetStatus;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// How a leaf of a target ended.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Leaf {
    status: TargetStatus,
    /// Its cases that failed or have no result, by their IDs in the leaf. `None` when the report does
    /// not name each of them.
    not_green: Option<BTreeSet<String>>,
}

impl Leaf {
    pub(super) const fn status(&self) -> TargetStatus {
        self.status
    }

    pub(super) const fn not_green(&self) -> Option<&BTreeSet<String>> {
        self.not_green.as_ref()
    }
}

/// Each target of the report `doc` with its end.
pub(super) fn ended(doc: &Value) -> impl Iterator<Item = (String, Ended)> + '_ {
    rows(doc, "targets").filter_map(|row| {
        let (name, status) = end(row)?;
        let named = Named::new(doc, name);
        let parts: Vec<_> = rows(row, "parts").collect();
        let leaves: BTreeMap<_, _> = if parts.is_empty() {
            let leaf = named.leaf(row, status, "");
            [(name.to_owned(), leaf)].into()
        } else {
            let leaf = |row: &Value| {
                let (part, status) = end(row)?;
                Some((
                    part.to_owned(),
                    named.leaf(row, status, &format!("{part}::")),
                ))
            };
            parts.into_iter().filter_map(leaf).collect()
        };
        Some((name.to_owned(), Ended { status, leaves }))
    })
}

fn end(row: &Value) -> Option<(&str, TargetStatus)> {
    let status = TargetStatus::named(row["status"].as_str()?)?;
    Some((row["name"].as_str()?, status))
}

/// The cases of a target that the report names as not green.
struct Named<'d> {
    cases: BTreeSet<&'d str>,
    /// Whether the run stopped in the target before anyone knew all of its cases.
    cut: bool,
}

impl<'d> Named<'d> {
    fn new(doc: &'d Value, target: &str) -> Self {
        let failures = rows(doc, "failures").filter(|row| row["target"] == target);
        let named =
            failures.flat_map(|row| [&row["case"]].into_iter().chain(rows(row, "same_cause")));
        let stopped = Some(&doc["stopped"]).filter(|stopped| stopped["target"] == target);
        let left = stopped
            .into_iter()
            .flat_map(|stopped| rows(stopped, "not_run"));
        Self {
            cases: named.chain(left).filter_map(Value::as_str).collect(),
            cut: stopped.is_some_and(|stopped| stopped["not_run"].is_null()),
        }
    }

    /// The end of the leaf in `row`, whose cases start with `prefix`.
    fn leaf(&self, row: &Value, status: TargetStatus, prefix: &str) -> Leaf {
        let own = self
            .cases
            .iter()
            .filter_map(|case| case.strip_prefix(prefix));
        let own: BTreeSet<_> = own.map(str::to_owned).collect();
        let count = |key: &str| row["cases"][key].as_u64();
        let all: Option<u64> = ["failed", "not_run", "unjudged"]
            .map(count)
            .into_iter()
            .sum();
        // A long list is cut, and a build that broke names no case.
        let each = !self.cut && !own.is_empty() && all == u64::try_from(own.len()).ok();
        Leaf {
            status,
            not_green: (status == TargetStatus::Failed && each).then_some(own),
        }
    }
}

#[cfg(test)]
mod tests;
