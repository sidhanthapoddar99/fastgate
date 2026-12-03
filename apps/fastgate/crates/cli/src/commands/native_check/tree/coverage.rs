//! Translate the retired check's evidence into coverage backed by READ questions.

use super::{Subjects, error, rung};
use fastgate_config::Loaded;
use fastgate_lint::{Job, Tool};
use fastgate_select::Rung;
use fastgate_tree::{Check, Coverage, Label, Root, Shape};
use std::collections::BTreeSet;
use std::path::Path;

pub(in super::super) fn coverage(
    loaded: &Loaded,
    job: &Job<'_>,
    covered_paths: &BTreeSet<String>,
    shape: &Shape,
) -> Result<Coverage, String> {
    let subjects = Subjects::of(loaded, job)?;
    coverage_rows(job.unit.tool, &subjects.rungs, covered_paths, shape)
}

pub(super) fn coverage_rows(
    tool: Tool,
    rungs: &BTreeSet<Rung>,
    covered_paths: &BTreeSet<String>,
    shape: &Shape,
) -> Result<Coverage, String> {
    let labels = covered_paths
        .iter()
        .map(|path| checkout_label(path))
        .collect::<Result<Vec<_>, _>>()?;
    let mut coverage = Coverage::new();
    for &rung_id in rungs {
        let check = Check::new(tool.name(), "check", rung(rung_id)).map_err(error)?;
        for label in &labels {
            coverage.cover(&check, label.clone()).map_err(error)?;
        }
    }
    coverage.check(shape).map_err(error)?;
    Ok(coverage)
}

fn checkout_label(path: &str) -> Result<Label, String> {
    if path.is_empty() || fastgate_tree::forbidden(Path::new(path)) {
        return Err("a covered source cannot be placed in the checkout".into());
    }
    Label::new(Root::Checkout, path.as_bytes()).map_err(error)
}
