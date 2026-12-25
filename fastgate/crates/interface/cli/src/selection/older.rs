//! The checks that a command asks although no change leads to them, because they were not green in
//! this checkout before.

use fastgate_analytics::local_time;
use fastgate_workspace::select::{Reason, Unseen, Why};
use std::collections::BTreeMap;

/// Each check that no change leads to, with the moment since when it has not been green here.
pub(crate) type Older = BTreeMap<String, i64>;

/// Since when a check has not been green here, when that is the only one of the `reasons` to ask it.
pub(crate) fn since<'r>(reasons: impl IntoIterator<Item = &'r Reason>) -> Option<i64> {
    let since = |reason: &Reason| match reason.why {
        Why::Unseen {
            by: Unseen::NotGreen { since_ms },
            ..
        } => Some(since_ms),
        _ => None,
    };
    let all: Option<Vec<_>> = reasons.into_iter().map(since).collect();
    all?.into_iter().min()
}

/// The checks of a selection that only their own earlier end asks for.
pub(crate) fn of(reasons: &BTreeMap<String, Vec<Reason>>) -> Older {
    let older = reasons
        .iter()
        .filter_map(|(name, reasons)| Some((name.clone(), since(reasons)?)));
    older.collect()
}

/// The words for a check that is not green here since `ms`.
pub(crate) fn words(ms: i64) -> String {
    match local_time::minute(ms) {
        Ok(minute) => format!("not green in this checkout since {minute}"),
        Err(_) => "not green in this checkout since an earlier run".to_owned(),
    }
}
