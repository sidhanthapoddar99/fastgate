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
    use fastgate_workspace::config::{Find, load_global};

    fn view(global: &str) -> ConfigView {
        let (home, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let project = "[general]\nid = \"p\"\n[boundary.all]\npaths = [\"**\"]\n\
            [target.t]\nboundary = \"all\"\nrunner = \"command\"\ncommand = [\"true\"]\n";
        fastgate_workspace::config::migrate::write_test_project(
            root.path().join("fastgate.toml"),
            project,
        )
        .unwrap();
        std::fs::write(home.path().join("fastgate.toml"), global).unwrap();
        let global = load_global(home.path()).map_err(|_| "line 1 is no TOML".to_owned());
        let options = LoadOptions::files_only(Find::Upward(root.path().into()));
        match read(&options, global.as_ref(), 5).view {
            Part::Read(view) => view,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_machines_own_settings_stand_among_the_projects_with_their_place() {
        let view = view("[reserve]\ncpu = \"8\"\n\n[retention]\nmax-trace-bytes = 14\n");
        let row = |key: &str| {
            let found = view.rows.iter().find(|r| r.key == key);
            found.unwrap_or_else(|| panic!("no {key}"))
        };
        let end = |key: &str, at: &str| row(key).source.ends_with(&format!("fastgate.toml:{at}"));
        assert!(row("reserve.cpu").value == "8" && end("reserve.cpu", "2:7"));
        assert!(row("retention.max-trace-bytes").value == "14");
        assert!(end("retention.max-trace-bytes", "5:19"));
        assert_eq!(row("reserve.starve-after").value, "10m");
        assert_eq!(row("reserve.starve-after").source, "built-in default");
        assert!(
            view.rows.is_sorted_by(|a, b| a.key < b.key),
            "each key once"
        );
        assert!(view.warnings.is_empty(), "{:?}", view.warnings);
    }

    #[test]
    fn a_project_in_yaml_has_each_setting_once_and_in_the_words_of_its_file() {
        let (home, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let write = |file: std::path::PathBuf, text: &str| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        };
        write(root.path().join(".fastgate/fastgate.yaml"), "id: p\n");
        write(
            root.path().join(".fastgate/boundaries/all.yaml"),
            "paths: [\"**\"]\nreuse: false\ncustom: { t: { type: test, run: [\"true\"] } }\n",
        );
        write(
            home.path().join("fastgate.yaml"),
            "check-updates: false\nreserve: { cpu: 8 }\n",
        );
        let global = load_global(home.path()).map_err(|_| "unreadable".to_owned());
        let options = LoadOptions {
            home: Some(home.path().into()),
            ..LoadOptions::files_only(Find::Upward(root.path().into()))
        };
        let Part::Read(view) = read(&options, global.as_ref(), 5).view else {
            panic!("the project loads");
        };
        let named = |key: &str| view.rows.iter().filter(|row| row.key == key).count();
        for key in ["all.t.run", "check-updates", "reserve.cpu"] {
            assert_eq!(named(key), 1, "{key}: {:?}", view.rows);
        }
        assert_eq!(named("general.check-updates"), 0);
        // A check has the boundary's value as its own, with the place that says so.
        let reuse = view.rows.iter().find(|row| row.key == "all.t.reuse");
        let reuse = reuse.expect("the check's own row");
        assert_eq!(reuse.value, "false");
        let place = ".fastgate/boundaries/all.yaml:2:8";
        assert!(reuse.source.ends_with(place), "{}", reuse.source);
    }

    #[test]
    fn machine_settings_that_do_not_load_are_a_warning_and_not_a_default() {
        let view = view("[reserve\n");
        assert!(view.rows.iter().all(|r| !r.key.starts_with("reserve.")));
        let said = "the machine's own settings could not be read: line 1 is no TOML";
        assert_eq!(view.warnings, [said]);
    }
}
