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
    /// Those that `lane`, which this run holds, has in `folder` for the checkout of `workspace`.
    /// Taking the lane has just brought its record up to date.
    pub(in crate::builds) fn of(
        lane: &Lane,
        workspace: &Path,
        folder: &Path,
    ) -> Result<Self, String> {
        let state: State = read(&lane.dir.join(STATE)).ok_or("the lane has no record")?;
        if state.last.as_ref() != Some(&lane.id) || super::id(workspace)? != lane.id {
            return Err("the lane is another checkout's".into());
        }
        let below = folder
            .strip_prefix(super::build_dir(&lane.dir))
            .map_err(|_| "the folder is not the lane's")?;
        let mine = state.made.iter().filter(|(_, owner)| **owner == lane.id);
        let units: BTreeSet<PathBuf> = mine
            .filter(|(path, _)| path.parent() == Some(below))
            .filter_map(|(path, _)| path.file_name().map(PathBuf::from))
            .collect();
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
