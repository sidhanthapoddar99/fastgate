//! What a run left on this machine beside its records: its report, which tells in whole sentences why
//! a target ran again, and its log.

use super::source::{Kind, Source};
use crate::frame::spec::Failure;
use crate::runview::retained::{self, REPORT};
use fastgate_analytics::commands::Command;
use fastgate_diag::{Diagnostic, codes::home::HOME_IO};
use fastgate_store::ProjectId;
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, Default, Serialize)]
pub(super) struct Kept {
    /// `None` when it is no longer kept, or for an export.
    pub(super) report: Option<PathBuf>,
    #[serde(skip)]
    pub(super) older: bool,
    pub(super) log: Option<PathBuf>,
    /// Each target that ran though an earlier pass might have stood in for it.
    pub(super) again: Vec<Again>,
}

#[derive(Debug, Serialize)]
pub(super) struct Again {
    pub(super) target: String,
    pub(super) why: String,
}

impl Kept {
    /// Looks on this machine alone: an export's paths name nothing here.
    pub(super) fn of(source: &Source, run: &Command) -> Result<Self, Failure> {
        let path = match source.told.kind {
            Kind::Store => report_path(run)?,
            Kind::Export => None,
        };
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let saved = retained::saved(&path).map_err(|e| {
            let why = format!("the report of the run could not be read: {e}");
            Diagnostic::error(&HOME_IO, why)
        })?;
        Ok(match saved {
            retained::Lookup::Missing => Self::default(),
            retained::Lookup::Older => Self {
                older: true,
                ..Self::default()
            },
            retained::Lookup::Current(saved) => Self {
                log: saved.log().map(PathBuf::from),
                again: again(saved.report()),
                report: Some(path),
                older: false,
            },
        })
    }
}

/// Where its report is. An older fastgate did not record it, and a run's folder has its name.
fn report_path(run: &Command) -> Result<Option<PathBuf>, Failure> {
    if let Some(path) = &run.report {
        return Ok(Some(path.into()));
    }
    if run.command != "run" {
        return Ok(None);
    }
    let home = fastgate_store::locate()?.path;
    let project = ProjectId::explicit(&run.project)?;
    let folder = retained::directory(&home, &project).join(&run.id);
    Ok(Some(folder.join(REPORT)))
}

/// Why each check ran again in a current report.
fn again(report: &Value) -> Vec<Again> {
    report["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|target| target["cache"]["state"] == "fresh")
        .filter_map(|target| {
            Some(Again {
                target: target["name"].as_str()?.to_owned(),
                why: target["cache"]["why"].as_str()?.to_owned(),
            })
        })
        .collect()
}
