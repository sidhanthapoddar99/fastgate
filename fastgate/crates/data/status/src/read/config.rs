//! The config in force for the folder in view, masked as `config show` masks it.

use crate::doc::{ConfigRow, ConfigView, Part};
use fastgate_workspace::config::{LoadOptions, Loaded, show};

/// Every value in force with its source, the project's and the ones of this computer. A build with
/// the schemas has the ones that nothing sets too.
/// A folder with no project file is `none`; a config that does not load is unknown, with the
/// loader's own messages.
pub(crate) fn read(options: &LoadOptions, now_ms: u64) -> Part<ConfigView> {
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
            return match missing {
                true => Part::None { why },
                false => Part::Unknown { why },
            };
        }
    };
    Part::Read(config_view(&loaded, now_ms))
}

fn config_view(loaded: &Loaded, now_ms: u64) -> ConfigView {
    let mut found = show::effective(loaded);
    found.sort_by(|a, b| a.key.cmp(&b.key));
    ConfigView {
        root: loaded.root.clone(),
        file: loaded.file.clone(),
        rows: found.into_iter().map(row_view).collect(),
        warnings: loaded.warnings.iter().map(|d| d.cause.clone()).collect(),
        read_at_ms: now_ms,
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
    use fastgate_workspace::config::{Find, test_project};

    /// The view of a project with one check, in a home with these settings.
    fn view(settings: &str) -> Part<ConfigView> {
        let (home, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        test_project::write(
            root.path(),
            &[
                ("fastgate.yaml", "id: p\n"),
                (
                    "boundaries/all.yaml",
                    "paths: [\"**\"]\ncustom: { t: { type: test, run: [\"true\"] } }\n",
                ),
            ],
        );
        std::fs::write(home.path().join("fastgate.yaml"), settings).unwrap();
        let options = LoadOptions {
            home: Some(home.path().into()),
            ..LoadOptions::files_only(Find::Upward(root.path().into()))
        };
        read(&options, 5)
    }

    #[test]
    fn the_machines_own_settings_stand_among_the_projects_with_their_place() {
        let view =
            view("check-updates: false\nreserve:\n  cpu: 8\nretention:\n  max-trace-bytes: 14\n");
        let Part::Read(view) = view else {
            panic!("{view:?}");
        };
        let row = |key: &str| {
            let mut found = view.rows.iter().filter(|r| r.key == key);
            let row = found.next().unwrap_or_else(|| panic!("no {key}: {view:?}"));
            assert!(found.next().is_none(), "{key} stands there once: {view:?}");
            row
        };
        let end = |key: &str, at: &str| row(key).source.ends_with(&format!("fastgate.yaml:{at}"));
        assert!(row("all.t.run").source.ends_with("all.yaml:2:33"));
        assert!(row("check-updates").value == "false" && end("check-updates", "1:16"));
        assert!(row("reserve.cpu").value == "8" && end("reserve.cpu", "3:8"));
        assert!(row("retention.max-trace-bytes").value == "14");
        assert!(end("retention.max-trace-bytes", "5:20"));
        let inside = view.rows.iter().any(|r| r.key == "general.check-updates");
        assert!(!inside, "the words of the file: {view:?}");
        assert!(
            view.rows.is_sorted_by(|a, b| a.key < b.key),
            "each key once"
        );
        assert!(view.warnings.is_empty(), "{:?}", view.warnings);
    }

    #[test]
    fn machine_settings_that_do_not_load_leave_no_default_in_their_place() {
        let view = view("reserve: { cpu: lots }\n");
        assert!(
            matches!(&view, Part::Unknown { why } if why.contains("reserve.cpu")),
            "{view:?}"
        );
    }
}
