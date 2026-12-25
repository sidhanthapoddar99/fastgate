//! The config in force for the folder in view, masked as `config show` masks it.

use crate::doc::{ConfigRow, ConfigView, Part};
use fastgate_workspace::config::{LoadOptions, LoadedGlobal, show};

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

/// Every value in force, set or not, with its source: the project's, and the machine's own from
/// `global`, or a warning that says why those could not be read. A folder with no project file is
/// `none`; a config that does not load is unknown, with the loader's own messages.
pub(crate) fn read(
    options: &LoadOptions,
    global: Result<&LoadedGlobal, &String>,
    now_ms: u64,
) -> Read {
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
    config_view(&loaded, global, now_ms)
}

fn config_view(
    loaded: &fastgate_workspace::config::Loaded,
    global: Result<&LoadedGlobal, &String>,
    now_ms: u64,
) -> Read {
    let mut found = show::effective(loaded);
    let mut warnings: Vec<String> = loaded.warnings.iter().map(|d| d.cause.clone()).collect();
    let own = match loaded.written() {
        // The rows of the files in `.fastgate/` have the machine's own among them.
        Some(_) => Ok(Vec::new()),
        None => global.map_err(Clone::clone).and_then(show::global),
    };
    match own {
        Ok(rows) => found.extend(rows),
        Err(why) => warnings.push(format!(
            "the machine's own settings could not be read: {why}"
        )),
    }
    found.sort_by(|a, b| a.key.cmp(&b.key));
    Read {
        view: Part::Read(ConfigView {
            root: loaded.root.clone(),
            file: loaded.file.clone(),
            rows: found.into_iter().map(row_view).collect(),
            warnings,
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
    use fastgate_workspace::config::{Find, load_global, test_project};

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
        let global = load_global(home.path()).map_err(|_| "unreadable".to_owned());
        let options = LoadOptions {
            home: Some(home.path().into()),
            ..LoadOptions::files_only(Find::Upward(root.path().into()))
        };
        read(&options, global.as_ref(), 5).view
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
        let view = view("reserve: [\n");
        assert!(
            matches!(&view, Part::Unknown { why } if !why.is_empty()),
            "{view:?}"
        );
    }
}
