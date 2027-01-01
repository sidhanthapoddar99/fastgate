//! The incremental folders of a lane that the checkout which has it now may read.
//!
//! They stay below the lane's build folder when the lane goes to another checkout, each under its
//! own checkout's name in the lane's record, and go when that checkout is gone.

use super::{STATE, State, read};
use fastgate_run::placement::Lane;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One checkout's incremental folders in a lane.
#[derive(Serialize, Deserialize)]
pub(in crate::builds) struct Seeds {
    /// The checkout's ID in the lane.
    pub id: String,
    pub workspace: PathBuf,
    pub units: BTreeSet<PathBuf>,
    #[serde(default)]
    pub outputs: fastgate_queue::builds::packages::policy::Outputs,
}

impl Seeds {
    /// Those that `lane`, which this run holds, has for the checkout of `workspace`, of every Cargo
    /// profile. Taking the lane has just brought its record up to date.
    pub(in crate::builds) fn of(lane: &Lane, workspace: &Path) -> Result<Self, String> {
        let state: State = read(&lane.dir.join(STATE)).ok_or("the lane has no record")?;
        if state.last.as_ref() != Some(&lane.id) || super::id(workspace)? != lane.id {
            return Err("the lane is another checkout's".into());
        }
        let mine = state.made.iter().filter(|(_, owner)| **owner == lane.id);
        // `<profile>/incremental/<unit>`, beside `<profile>/build/<package>/<unit>`.
        let unit = |path: &PathBuf| {
            let folder = path.parent().filter(|dir| dir.ends_with("incremental"))?;
            (folder.iter().count() == 2).then_some(path.file_name()?.into())
        };
        let units: BTreeSet<PathBuf> = mine.filter_map(|(path, _)| unit(path)).collect();
        if units.is_empty() {
            return Err("this checkout has no incremental files in the lane yet".into());
        }
        Ok(Self {
            id: lane.id.clone(),
            workspace: workspace.to_owned(),
            units,
            outputs: fastgate_queue::builds::packages::policy::outputs()
                .map_err(|e| e.to_string())?,
        })
    }
}
