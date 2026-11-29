//! The extra targets fast-gate may select beyond Studio's, each with its reason, and a check that
//! both review edges are in the port. An extra that matches none of these fails the parity check,
//! so a new difference is explained or fixed; a missing edge fails on its own, because dropping an
//! edge brings fast-gate closer to the old oracle and no extra would show it.

use crate::oracle::Answer;
use fast_gate_select::{Changes, Compiled, Reason, Why, select};

/// Review edge: document-service-db's canvas_http_ws boots the real platform API, so a change the
/// API owns reaches the database suite. Studio's map lacks the edge.
pub const API_REACHES_SERVICE_DB: &str = "review edge: platform-api reaches document-service-db, because canvas_http_ws boots the real API";

/// Review edge: the platform API's tests read the shared project-events fixture. Studio's map
/// gives the file to `shared` only.
pub const PROJECT_EVENTS_SELECTS_API: &str = "review edge: web-shared's project-events.json fixture selects platform-api, whose tests read it";

/// A documentation file in a family's vendor folder: Studio's documentation arm comes before its
/// vendor read, so it runs no suite; fast-gate's readers win over an ignore, so `ctl` runs. ctl's
/// registry test needs each vendor folder to exist, and a folder lives only through its files.
pub const VENDOR_DOC_SELECTS_CTL: &str = "a documentation file in a family's vendor folder selects ctl, whose registry test needs the folder; Studio's documentation arm comes first";

/// The vendor read of `ctl` in the port.
const VENDOR_READ: &str = "apps/packages/documents/**/vendor/**";

/// The one fixture the second edge names.
pub const PROJECT_EVENTS: &str = "apps/packages/web-shared/api/fixtures/project-events.json";

/// The reason took the direct step platform-api → document-service-db as its last step.
fn api_to_db(reason: &Reason) -> bool {
    let Why::Owner { owner, via, .. } = &reason.why else {
        return false;
    };
    let mut chain: Vec<&str> = vec![owner.as_str()];
    chain.extend(via.iter().map(String::as_str));
    chain.ends_with(&["platform-api", "document-service-db"])
}

/// The reason is the API's read of the exact fixture, for that exact path.
fn reads_project_events(reason: &Reason) -> bool {
    reason.path.as_deref() == Some(PROJECT_EVENTS)
        && matches!(&reason.why, Why::Reads { pattern } if pattern.glob == PROJECT_EVENTS)
}

/// The reason is ctl's vendor read, for a documentation file inside a family's vendor folder.
fn reads_vendor_doc(reason: &Reason) -> bool {
    let Some(path) = reason.path.as_deref() else {
        return false;
    };
    let doc = ["README.md", "AGENTS.md", "CLAUDE.md"]
        .iter()
        .any(|name| path.rsplit('/').next() == Some(name));
    doc && path.starts_with("apps/packages/documents/")
        && path.contains("/vendor/")
        && matches!(&reason.why, Why::Reads { pattern } if pattern.glob == VENDOR_READ)
}

/// The accepted explanation for one extra target, or `None`.
pub fn explain(target: &str, reasons: &[Reason], _oracle: &Answer) -> Option<&'static str> {
    if target == "document-service-db" && reasons.iter().any(api_to_db) {
        return Some(API_REACHES_SERVICE_DB);
    }
    if target == "platform-api" && reasons.iter().any(reads_project_events) {
        return Some(PROJECT_EVENTS_SELECTS_API);
    }
    if target == "ctl" && reasons.iter().any(reads_vendor_doc) {
        return Some(VENDOR_DOC_SELECTS_CTL);
    }
    None
}

/// Each review edge the port lacks, in words: an API source must select document-service-db
/// through the direct edge, and the fixture must select platform-api through its exact read.
pub fn missing_edges(compiled: &Compiled) -> Vec<String> {
    let mut missing = Vec::new();
    let check = |path: &str, target: &str, holds: fn(&Reason) -> bool| {
        let changes = Changes {
            paths: vec![path.to_string()],
            outside: Vec::new(),
        };
        let plan = select(compiled, &changes).expect("selection");
        let all = plan
            .run
            .iter()
            .chain(plan.covered.iter().map(|c| &c.target));
        all.filter(|p| p.name == target)
            .any(|p| p.reasons.iter().any(holds))
    };
    if !check("apps/platform-api/app.py", "document-service-db", api_to_db) {
        missing.push(API_REACHES_SERVICE_DB.to_string());
    }
    if !check(PROJECT_EVENTS, "platform-api", reads_project_events) {
        missing.push(PROJECT_EVENTS_SELECTS_API.to_string());
    }
    missing
}
