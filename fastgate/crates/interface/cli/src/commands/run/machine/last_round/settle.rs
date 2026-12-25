//! Verifies that a green last round settled over one quiet tree, and turns it into exit 3 if any
//! target failed to store its pass or moved before the round ended.

use super::{Ctx, Diagnostic, Failure, again, output_fault};
use crate::frame::{emit, render};
use fastgate_analytics::commands::Proof;
use fastgate_diag::codes::run as code;
use fastgate_run::TargetStatus;
use fastgate_run::verdict_cache::Moved;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Proves a green last round settled over one quiet tree: every target in `left` kept or reused a
/// verified pass, and every leaf of `left` still matches at the end of the round.
pub(super) fn unsettled(
    doc: &Value,
    left: &[String],
    recheck: impl FnOnce(&[String]) -> BTreeMap<String, Moved>,
) -> Option<(BTreeSet<String>, Vec<Diagnostic>)> {
    if doc["exit_code"] != 0 {
        return None;
    }
    let rows = doc["targets"].as_array()?;
    let (mut refused, mut diags) = (BTreeSet::new(), Vec::new());
    let mut check = Vec::new();
    for name in left {
        let Some(row) = rows.iter().find(|row| row["name"].as_str() == Some(name)) else {
            continue;
        };
        if row["status"] != TargetStatus::Passed.name() {
            continue;
        }
        if let Some(why) = missing_pass(row) {
            refused.insert(name.clone());
            diags.push(unstored_refusal(name, &why));
        } else {
            check.push(name.clone());
        }
    }
    if !check.is_empty() {
        for (leaf, moved) in recheck(&check) {
            refused.insert(leaf.clone());
            diags.push(again::refusal(&leaf, &moved));
        }
    }
    (!diags.is_empty()).then_some((refused, diags))
}

/// Turns a green last-round report into exit 3 when files were still moving during the last round.
pub(super) fn refuse_green(
    ctx: &Ctx<'_>,
    printed: &mut emit::Printed,
    doc: &mut Value,
    refused: &BTreeSet<String>,
    diags: &[Diagnostic],
) -> Result<(), Failure> {
    let demoted = demote_targets(doc, refused);
    if let Some(counts) = doc["verdict"]["targets"].as_object_mut() {
        adjust(counts, "passed", |n| n.saturating_sub(demoted));
        adjust(counts, "not_run", |n| n.saturating_add(demoted));
    }
    doc["ok"] = json!(false);
    doc["exit_code"] = json!(3);
    doc["verdict"]["state"] = json!("could_not_run");
    if let Some(first) = diags.first() {
        doc["verdict"]["reason"] = json!(first.cause);
    }
    if let Some(diagnostics) = doc["diagnostics"].as_array_mut() {
        for diag in diags {
            diagnostics.push(serde_json::to_value(render::json(diag)).map_err(output_fault)?);
        }
    }
    printed.exit = 3;
    if ctx.json {
        printed.stdout =
            emit::bounded_run_json(doc, emit::JOB_REPORT_LIMIT).map_err(output_fault)?;
    } else {
        printed.stdout.clear();
        for diag in diags {
            printed.stderr.push_str(&render::text(diag));
        }
        printed.run_document = Some(doc.clone());
    }
    Ok(())
}

fn demote_targets(doc: &mut Value, refused: &BTreeSet<String>) -> u64 {
    let Some(rows) = doc["targets"].as_array_mut() else {
        return 0;
    };
    let mut demoted = 0;
    for row in rows.iter_mut() {
        let hit = row["name"].as_str().is_some_and(|n| refused.contains(n))
            || row["parts"].as_array().is_some_and(|parts| {
                parts
                    .iter()
                    .any(|p| p["name"].as_str().is_some_and(|n| refused.contains(n)))
            });
        if hit && row["status"] == TargetStatus::Passed.name() {
            row["status"] = json!(TargetStatus::NotRun.name());
            demoted += 1;
        }
    }
    demoted
}

fn adjust(counts: &mut Map<String, Value>, key: &str, f: impl FnOnce(u64) -> u64) {
    if let Some(n) = counts.get(key).and_then(Value::as_u64) {
        counts.insert(key.to_owned(), json!(f(n)));
    }
}

/// The reason a passed row stored no pass (`proof.checked == "not_stored"`), across parts if any.
pub(super) fn unstored_why(row: &Value) -> Option<String> {
    if let Some(parts) = row["parts"].as_array().filter(|parts| !parts.is_empty()) {
        return parts.iter().find_map(unstored_why);
    }
    (row["proof"]["checked"].as_str() == Some(Proof::NOT_STORED)).then(|| {
        row["proof"]["checked_why"]
            .as_str()
            .unwrap_or("its files changed while it ran")
            .to_owned()
    })
}

/// Why a passed row in the last round did not produce a verified stored or reused pass.
fn missing_pass(row: &Value) -> Option<String> {
    if let Some(parts) = row["parts"].as_array().filter(|parts| !parts.is_empty()) {
        return parts
            .iter()
            .filter(|part| part["status"] == TargetStatus::Passed.name())
            .find_map(missing_pass);
    }
    match row["proof"]["checked"].as_str() {
        Some(Proof::STORED | Proof::REUSED) => None,
        Some(Proof::NOT_STORED) => Some(
            row["proof"]["checked_why"]
                .as_str()
                .unwrap_or("its files changed while it ran")
                .to_owned(),
        ),
        _ => Some("its pass was not stored".to_owned()),
    }
}

fn unstored_refusal(target: &str, why: &str) -> Diagnostic {
    Diagnostic::error(
        &code::REUSED_PASS_MOVED,
        format!(
            "`{target}` ran in the last round, but its pass could not be stored ({why}). \
             Run again once the files stand still"
        ),
    )
    .next("fastgate run")
}
