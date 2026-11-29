//! The extra targets fast-gate may select beyond Studio's, each with its reason. An extra that
//! matches none of these fails the parity check, so a new difference is explained or fixed.

use crate::oracle::Answer;
use fast_gate_select::{Reason, Why};

/// Review edge: document-service-db's canvas_http_ws boots the real platform API, so a change the
/// API owns reaches the database suite. Studio's map lacks the edge.
pub const API_REACHES_SERVICE_DB: &str = "review edge: platform-api reaches document-service-db, because canvas_http_ws boots the real API";

/// Review edge: the platform API's tests read the shared project-events fixture. Studio's map
/// gives the file to `shared` only.
pub const PROJECT_EVENTS_SELECTS_API: &str = "review edge: web-shared's project-events.json fixture selects platform-api, whose tests read it";

fn via_api(reason: &Reason) -> bool {
    match &reason.why {
        Why::Owner { owner, via, .. } => {
            owner == "platform-api" || via.iter().any(|s| s == "platform-api")
        }
        _ => false,
    }
}

fn reads(reason: &Reason, glob_end: &str) -> bool {
    matches!(&reason.why, Why::Reads { pattern } if pattern.glob.ends_with(glob_end))
}

/// The accepted explanation for one extra target, or `None`.
pub fn explain(target: &str, reasons: &[Reason], _oracle: &Answer) -> Option<&'static str> {
    if target == "document-service-db" && reasons.iter().any(via_api) {
        return Some(API_REACHES_SERVICE_DB);
    }
    if target == "platform-api"
        && reasons
            .iter()
            .any(|r| reads(r, "fixtures/project-events.json"))
    {
        return Some(PROJECT_EVENTS_SELECTS_API);
    }
    None
}
