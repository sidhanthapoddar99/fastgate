//! The targets that passed on a build alone, because no test reaches the change, so that a green run
//! never reads as if a test had shown it.

use super::{rows, verdict::single_line};
use serde_json::Value;

pub(super) const NONE: &str = "no test here yet";

/// `untested: rust.unit: no test reaches this change; built core, web`, for each such target.
pub(crate) fn lines(doc: &Value) -> Vec<String> {
    if doc["no_work"] == "no_tests" {
        return vec![NONE.into()];
    }
    let idle = rows(doc, "targets").filter(|target| target["cases"]["selected"] == 0);
    let said = idle.filter_map(|target| {
        if target["untested"].as_array().is_some_and(Vec::is_empty) {
            return Some(NONE.into());
        }
        let packages = rows(target, "untested").filter_map(Value::as_str);
        let packages = packages.collect::<Vec<_>>().join(", ");
        let name = target["name"].as_str()?;
        let line = format!("untested: {name}: no test reaches this change; built {packages}");
        (!packages.is_empty()).then(|| single_line(&line))
    });
    said.collect()
}
