//! The config in force for the folder in view, masked as `config show` masks it.

use crate::doc::{ConfigRow, ConfigView, Part};
use fastgate_workspace::config::{LoadOptions, Loaded, show};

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

/// Every value in force with its source, the project's and the ones of this computer. A build with
/// the schemas has the ones that nothing sets too.
/// A folder with no project file is `none`; a config that does not load is unknown, with the
/// loader's own messages.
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

fn config_view(loaded: &Loaded, now_ms: u64) -> Read {
    let mut found = show::effective(loaded);
    found.sort_by(|a, b| a.key.cmp(&b.key));
    Read {
        view: Part::Read(ConfigView {
            root: loaded.root.clone(),
            file: loaded.file.clone(),
            rows: found.into_iter().map(row_view).collect(),
            warnings: loaded.warnings.iter().map(|d| d.cause.clone()).collect(),
            read_at_ms: now_ms,
        }),
        explicit_project: loaded.config.project_id.clone(),
    }
}

fn row_view(row: show::Row) -> ConfigRow {
    ConfigRow {
        value: match &row.value {
            serde_json::Value::String(text) => text.clone(),
            other => other.to_string(),
        },
        source: row.source.to_string(),
        overrides: u32::try_from(row.overrides.len()).unwrap_or(u32::MAX),
        key: row.key,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::Find;

    /// What is read for a project with one check, on a computer with these settings.
    fn view(computer: &str) -> Part<ConfigView> {
        let (home, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let write = |file: std::path::PathBuf, text: &str| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        };
        write(root.path().join(".fastgate/fastgate.yaml"), "id: p\n");
        write(
            root.path().join(".fastgate/boundaries/all.yaml"),
            "paths: [\"**\"]\ncustom: { t: { type: test, run: [\"true\"] } }\n",
        );
        write(home.path().join("fastgate.yaml"), computer);
        let options = LoadOptions {
            home: Some(home.path().into()),
            ..LoadOptions::files_only(Find::Upward(root.path().into()))
        };
        read(&options, 5).view
    }

    fn rows(computer: &str) -> Vec<ConfigRow> {
        match view(computer) {
            Part::Read(view) => {
                assert!(view.warnings.is_empty(), "{:?}", view.warnings);
                view.rows
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_settings_of_the_computer_stand_among_the_projects_with_their_place() {
        let rows =
            rows("check-updates: false\nreserve:\n  cpu: 8\nretention:\n  max-trace-bytes: 14\n");
        let row = |key: &str| {
            let found = rows.iter().find(|r| r.key == key);
            found.unwrap_or_else(|| panic!("no {key}"))
        };
        let end = |key: &str, at: &str| row(key).source.ends_with(&format!("fastgate.yaml:{at}"));
        assert!(row("all.t.run").source.ends_with("all.yaml:2:33"));
        assert!(row("check-updates").value == "false" && end("check-updates", "1:16"));
        assert!(row("reserve.cpu").value == "8" && end("reserve.cpu", "3:8"));
        assert!(row("retention.max-trace-bytes").value == "14");
        assert!(end("retention.max-trace-bytes", "5:20"));
    }

    #[test]
    fn each_setting_stands_once_and_in_the_words_of_its_file() {
        let rows = rows("check-updates: false\nreserve: { cpu: 8 }\n");
        assert!(rows.is_sorted_by(|a, b| a.key < b.key), "each key once");
        let is_there = |key: &str| rows.iter().any(|row| row.key == key);
        for key in ["all.t.run", "check-updates", "reserve.cpu"] {
            assert!(is_there(key), "{key}: {rows:?}");
        }
        assert!(!is_there("general.check-updates"));
    }

    #[test]
    fn settings_of_the_computer_that_do_not_load_are_unknown_and_no_default() {
        let Part::Unknown { why } = view("reserve: { cpu: lots }\n") else {
            panic!("the settings load");
        };
        assert!(why.contains("reserve.cpu"), "{why}");
    }
}
