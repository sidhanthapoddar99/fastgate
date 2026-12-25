//! What a service's commands wrote after its plan was sealed, so its `cleanup` gets it too.
use crate::session::resources::service::{COPIES, UNNAMED, VALUES, Values};
use fastgate_base::fs::regular;
use fastgate_workspace::config::keys::resource::ResourceDef;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

type Env = BTreeMap<String, String>;

const LOST: &str = "cannot read what a service's commands wrote";

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Written {
    /// Beside the values of the running service. The commands run once.
    Values,
    /// In one file for each fresh copy. The commands run once for each.
    Copies,
}

impl Written {
    pub(super) fn of(spec: &ResourceDef, kept: bool) -> Option<Self> {
        spec.service.as_ref()?;
        // A service that lives for one run ends itself and its only copy together.
        Some(match kept || spec.release.is_none() {
            true => Self::Values,
            false => Self::Copies,
        })
    }

    /// The variables for each time that the commands run.
    pub(super) fn read(self, data: &Path) -> Result<Vec<Env>, String> {
        match self {
            // Without the file the service never got as far as to write anything.
            Self::Values if !data.join(VALUES).exists() => Ok(vec![Env::new()]),
            Self::Values => Ok(vec![Values::read(data)?.said]),
            Self::Copies => copies(&data.join(COPIES)),
        }
    }
}

fn copies(folder: &Path) -> Result<Vec<Env>, String> {
    let files = match std::fs::read_dir(folder) {
        Ok(files) => files,
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(LOST.into()),
    };
    let one = |file: std::io::Result<std::fs::DirEntry>| {
        let path = file.map_err(|_| LOST)?.path();
        let bytes = regular::read(&path, 64 * 1024).map_err(|_| LOST)?;
        let text = String::from_utf8(bytes.ok_or(LOST)?).map_err(|_| LOST)?;
        let whole = text == UNNAMED;
        let pairs = text.lines().filter_map(|line| line.split_once('='));
        // A killed command can leave half a line. What it says of a program's search never counts.
        let pairs = pairs.filter(|(name, _)| fastgate_base::env::resource_output_name(name));
        let copy: Env = pairs
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        // What was stopped before it named anything may have made nothing.
        Ok((whole || !copy.is_empty()).then_some(copy))
    };
    files.map(one).filter_map(Result::transpose).collect()
}
