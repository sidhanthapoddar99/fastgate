//! The config in force for the folder in view, masked as `config show` masks it.

use crate::doc::{ConfigRow, ConfigView, Part};
use fastgate_workspace::config::{LoadOptions, show};

pub(crate) struct Read {
    pub(crate) view: Part<ConfigView>,
    pub(crate) explicit_project: Option<String>,
}

impl Read {
    pub(crate) fn from_view(view: Part<ConfigView>) -> Self {
        Self {
            view,
            explicit_project: None,
        }
    }
}

/// Every value in force, set or not, with its source. A folder with no project file is `none`;
/// a config that does not load is unknown, with the loader's own messages.
pub(crate) fn read(options: &LoadOptions, now_ms: u64) -> Read {
    let loaded = match fastgate_workspace::config::load(options) {
        Ok(loaded) => loaded,
        Err(faults) => {
            let why = faults
                .iter()
                .map(|d| d.cause.clone())
                .collect::<Vec<_>>()
                .join("; ");
            let missing = faults
                .iter()
                .any(|d| d.code.id == fastgate_diag::codes::config::NOT_FOUND.id);
            return Read::from_view(if missing {
                Part::None { why }
            } else {
                Part::Unknown { why }
            });
        }
    };
    config_view(&loaded, now_ms)
}

fn config_view(loaded: &fastgate_workspace::config::Loaded, now_ms: u64) -> Read {
    let rows = show::effective(loaded)
        .into_iter()
        .map(|row| ConfigRow {
            value: match &row.value {
                serde_json::Value::String(text) => text.clone(),
                other => other.to_string(),
            },
            source: row.source.to_string(),
            overrides: u32::try_from(row.overrides.len()).unwrap_or(u32::MAX),
            key: row.key,
        })
        .collect();
    Read {
        view: Part::Read(ConfigView {
            root: loaded.root.clone(),
            file: loaded.file.clone(),
            rows,
            warnings: loaded.warnings.iter().map(|d| d.cause.clone()).collect(),
            read_at_ms: now_ms,
        }),
        explicit_project: loaded.config.project_id.clone(),
    }
}
