//! A recipe gets a working directory only after reuse has been decided. The directory
//! supplied by the machine is never a key, a requested value or a published output.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Measurement {
    pub directory: PathBuf,
    pub bytes: u64,
    pub peak: u64,
}

/// The machine can hold the pin through all commands and their cleanup.
pub trait Folders: Sync {
    fn claim(
        &self,
        name: &str,
        directory: &Path,
        measured: &Measurement,
    ) -> Result<Box<dyn Working>, String>;
    fn measure(&self, directory: &Path) -> Result<Measurement, String>;
}

pub trait Working {
    fn directory(&self) -> &Path;
    fn finish(self: Box<Self>, passed: bool) -> Result<Files, String>;
}

#[derive(Debug, Serialize)]
pub struct Files {
    pub capacity_bytes: u64,
    pub occupied_bytes: u64,
    pub write_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub name: String,
    pub placement: &'static str,
    pub reason: Option<String>,
    #[serde(flatten)]
    pub files: Option<Files>,
    #[serde(skip)]
    pub(super) measurement: Option<Measurement>,
}

pub(super) struct Place<'a> {
    root: PathBuf,
    working: Option<Box<dyn Working>>,
    folders: Option<&'a dyn Folders>,
    report: Report,
}

impl<'a> Place<'a> {
    pub(super) fn new(
        name: &str,
        root: PathBuf,
        prior: Option<Measurement>,
        folders: Option<&'a dyn Folders>,
    ) -> Self {
        let prior = prior.filter(|m| m.directory == root);
        let claim = match (folders, prior.as_ref()) {
            (None, _) => Err("this command cannot retry on disk".into()),
            (_, None) => Err("the first build measures the folder on disk".into()),
            (Some(folders), Some(size)) => folders.claim(name, &root, size),
        };
        let mut report = Report {
            name: name.into(),
            placement: if claim.is_ok() { "ram" } else { "disk" },
            reason: None,
            files: None,
            measurement: prior,
        };
        let working = match claim {
            Ok(folder) => Some(folder),
            Err(why) => {
                report.reason = Some(why);
                None
            }
        };
        Self {
            root,
            working,
            folders,
            report,
        }
    }

    pub(super) fn directory(&self) -> Option<&Path> {
        self.working.as_ref().map(|w| w.directory())
    }

    pub(super) fn finish(mut self, passed: bool) -> Report {
        if let Some(folder) = self.working {
            match folder.finish(passed) {
                Ok(files) => self.report.files = Some(files),
                Err(why) => self.report.reason = Some(why),
            }
        } else if passed && let Some(folders) = self.folders {
            match folders.measure(&self.root) {
                Ok(measurement) => self.report.measurement = Some(measurement),
                Err(why) => self.report.reason = Some(why),
            }
        }
        self.report
    }
}
