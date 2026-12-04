//! Translate the retired check's evidence into coverage backed by READ questions.

use super::{Subjects, error, rung};
use fastgate_config::Loaded;
use fastgate_lint::{Job, Tool, UnitResult};
use fastgate_select::Rung;
use fastgate_tree::{Check, Coverage, Label, PassRecord, Root, Shape};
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

pub(super) fn from_pass(
    record: &PassRecord,
    coverage: &Coverage,
    unit: &str,
    pin: &str,
    tool: Tool,
    rung_id: Rung,
    required: Option<&[String]>,
) -> Result<UnitResult, String> {
    let subject = Check::new(tool.name(), "check", rung(rung_id)).map_err(error)?;
    let labels = coverage
        .labels(&subject)
        .ok_or("the stored pass has no coverage for this check and rung")?;
    if let Some(paths) = required
        && (paths.is_empty()
            || paths
                .iter()
                .any(|path| !checkout_label(path).is_ok_and(|label| labels.contains(&label))))
    {
        return Err("the full pass does not cover the requested files".into());
    }
    let paths = labels.iter().map(path).collect::<Result<_, _>>()?;
    let version = record
        .version
        .as_deref()
        .filter(|version| *version == pin)
        .ok_or("the stored pass does not hold the pinned tool version")?;
    let files = usize::try_from(record.counts.files).map_err(error)?;
    let checked = usize::try_from(record.counts.checked).map_err(error)?;
    UnitResult::from_verified_pass(unit, tool.name(), version, files, checked, paths)
        .ok_or_else(|| "the stored pass's counts disagree with its coverage".into())
}

fn path(label: &Label) -> Result<String, String> {
    if label.root() != &Root::Checkout {
        return Err("native coverage names a source outside its checkout".into());
    }
    String::from_utf8(label.path()).map_err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_tree::{Counts, Digest, Lane};

    #[test]
    fn full_scope_credit_requires_the_requested_operands_and_the_matching_rung() {
        let mut coverage = Coverage::new();
        let lint = Check::new("oxlint", "check", "lint").unwrap();
        for file in ["app/a.ts", "app/b.ts"] {
            coverage
                .cover(&lint, checkout_label(file).unwrap())
                .unwrap();
        }
        let digest = Digest::of(b"record");
        let record = PassRecord {
            key: digest,
            weak: digest,
            shape: digest,
            answers: digest,
            coverage: coverage.digest(),
            counts: Counts {
                files: 2,
                checked: 2,
                ..Counts::default()
            },
            lane: Lane::operational("no read lease").unwrap(),
            run: "stored".into(),
            started_ms: 1,
            finished_ms: 2,
            version: Some("1.95.0".into()),
            producer_checkout: None,
            script_environment: None,
        };
        let result = from_pass(
            &record,
            &coverage,
            "app-lint",
            "1.95.0",
            Tool::Oxlint,
            Rung::Lint,
            Some(&["app/a.ts".into()]),
        )
        .unwrap();
        assert_eq!(
            result.covered_paths(),
            &BTreeSet::from(["app/a.ts".into(), "app/b.ts".into()])
        );
        for (rung, file) in [(Rung::Lint, "app/c.ts"), (Rung::Typecheck, "app/a.ts")] {
            assert!(
                from_pass(
                    &record,
                    &coverage,
                    "app-lint",
                    "1.95.0",
                    Tool::Oxlint,
                    rung,
                    Some(&[file.into()])
                )
                .is_err()
            );
        }
    }
}
