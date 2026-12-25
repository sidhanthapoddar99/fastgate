//! Test fixtures with one project-wide group of tests. Selection fixtures declare their
//! narrower boundaries directly. The caller still controls exactly when a fixture writes and
//! commits its config.

use fastgate_workspace::config::migrate;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

/// The one-file text each project's config was last written from, by the config's path.
static WRITTEN: LazyLock<Mutex<HashMap<PathBuf, String>>> = LazyLock::new(Mutex::default);

/// The table a test's config names its machine in: `cpu` threads and `memory` that the runs of the
/// project may use, all of it. Only [`machine_of`] reads it. It is no setting of fastgate, so it is
/// taken out before the config is written, and a config that reaches fastgate with it fails as an
/// unknown table.
const MACHINE: &str = "[machine]";

/// `text` without its machine, and the machine as the test queue reads it.
fn without_machine(text: &str) -> (String, Option<String>) {
    let mut named: Option<Vec<String>> = None;
    let (mut left, mut inside) = (String::new(), false);
    for line in text.split_inclusive('\n') {
        if line.trim() == MACHINE {
            (named, inside) = (Some(Vec::new()), true);
            continue;
        }
        let part = line
            .split_once('=')
            .map(|(key, value)| (key.trim(), value.trim()));
        match part.filter(|(key, _)| inside && matches!(*key, "cpu" | "memory")) {
            Some((key, value)) => {
                let value = value.trim_matches(['\'', '"']);
                named
                    .iter_mut()
                    .for_each(|n| n.push(format!("{key}={value}")));
            }
            None => {
                inside &= line.trim().is_empty();
                left.push_str(line);
            }
        }
    }
    (left, named.map(|parts| parts.join(" ")))
}

/// The environment that gives a run the machine that the config of its project names. A run in a
/// folder of the project has the project's.
pub(crate) fn machine_of(dir: &Path) -> Option<(&'static str, String)> {
    let written = WRITTEN.lock().unwrap();
    let named = |dir: &Path| {
        let here = written
            .iter()
            .filter(|(file, _)| file.parent() == Some(dir));
        here.filter_map(|(_, text)| without_machine(text).1).next()
    };
    let machine = super::form::machine(dir).or_else(|| dir.ancestors().find_map(named))?;
    Some((fastgate_queue::TEST_MACHINE_ENV, machine))
}

/// Writes a project's config from one text with its boundaries, targets and ignore list, each into
/// the file it belongs to.
pub(crate) fn write_test_project(
    path: impl AsRef<Path>,
    text: impl AsRef<[u8]>,
) -> std::io::Result<()> {
    let (path, text) = (path.as_ref(), text.as_ref());
    let text = String::from_utf8_lossy(text);
    migrate::write_test_project(path, without_machine(&text).0.as_bytes())?;
    written_from(path, &text);
    Ok(())
}

/// Notes the text of a config that was copied from a template instead of written.
pub(crate) fn written_from(path: &Path, text: &str) {
    let text = text.to_owned();
    WRITTEN.lock().unwrap().insert(path.to_owned(), text);
}

/// The one text the project's config was last written from, so a test can edit it and write it
/// again. A config this process did not write is read from the disk.
pub(crate) fn project_text(path: impl AsRef<Path>) -> std::io::Result<String> {
    let path = path.as_ref();
    let written = WRITTEN.lock().unwrap().get(path).cloned();
    written.map_or_else(|| std::fs::read_to_string(path), Ok)
}

pub(crate) fn write_project(path: impl AsRef<Path>, text: impl AsRef<str>) -> std::io::Result<()> {
    write_test_project(path, bounded(text))
}

pub(crate) fn bounded(text: impl AsRef<str>) -> String {
    let text = text.as_ref();
    let Ok(document) = toml::from_str::<toml::Table>(text) else {
        return text.to_owned();
    };
    let paths = if document.contains_key("rule") || document.contains_key("boundary") {
        // A fixture with explicit rules needs those rules to keep deciding the changed paths.
        "fastgate.toml"
    } else {
        "**"
    };
    let mut result = text.to_owned();
    let mut added = false;
    if let Some(targets) = document.get("target").and_then(toml::Value::as_table) {
        for (name, item) in targets {
            if item.get("boundary").is_some() {
                continue;
            }
            let header = format!("[target.{name}]");
            if !result.contains(&header) {
                continue;
            }
            result = result.replacen(&header, &format!("{header}\nboundary = 'fixture'"), 1);
            added = true;
        }
    }
    let existing = document.get("boundary");
    if (added || existing.is_none()) && existing.and_then(|map| map.get("fixture")).is_none() {
        let at = result.find("[target.").unwrap_or(result.len());
        result.insert_str(at, &format!("\n[boundary.fixture]\npaths = ['{paths}']\n"));
    }
    // A `tsc` target would run as `bun check` wherever the machine has Bun 1.5, so a fixture
    // that does not choose keeps tsc.
    let typescript = document.get("typescript");
    let typecheck = typescript.and_then(|section| section.get("typecheck"));
    let names_tsc = text.contains("'tsc'") || text.contains("\"tsc\"");
    if typecheck.is_none() && names_tsc {
        let at = result.find("[target.").unwrap_or(result.len());
        result.insert_str(at, "\n[typescript.typecheck]\nchecker = 'tsc'\n");
    }
    result
}
