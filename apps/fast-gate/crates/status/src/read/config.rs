//! The config in force for the folder in view, masked as `config show` masks it.

use crate::doc::{ConfigRow, ConfigView, Part};
use fast_gate_config::{LoadOptions, show};

/// Every value in force, set or not, with its source. A folder with no project file is `none`;
/// a config that does not load is unknown, with the loader's own messages.
pub fn read(options: &LoadOptions, now_ms: u64) -> Part<ConfigView> {
    let loaded = match fast_gate_config::load(options) {
        Ok(loaded) => loaded,
        Err(faults) => {
            let why = faults
                .iter()
                .map(|d| d.cause.clone())
                .collect::<Vec<_>>()
                .join("; ");
            let missing = faults
                .iter()
                .any(|d| d.code.id == fast_gate_diag::codes::config::NOT_FOUND.id);
            return if missing {
                Part::None { why }
            } else {
                Part::Unknown { why }
            };
        }
    };
    let rows = show::effective(&loaded)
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
    Part::Read(ConfigView {
        root: loaded.root.clone(),
        file: loaded.file.clone(),
        rows,
        warnings: loaded.warnings.iter().map(|d| d.cause.clone()).collect(),
        read_at_ms: now_ms,
    })
}
