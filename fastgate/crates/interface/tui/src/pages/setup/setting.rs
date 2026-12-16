//! A setting's value and the place it was set, as a person reads them.

use crate::cx::Cx;
use crate::say::cause;
use fastgate_status::{ConfigRow, ConfigView};

/// The source of a value that nobody set.
const BUILT_IN: &str = "built-in default";
const HIDDEN: &str = "[redacted]";

/// Whether someone set it.
pub(crate) fn changed(row: &ConfigRow) -> bool {
    row.source != BUILT_IN
}

/// The settings: what someone set first, then by key. The document has a row for each entry of a
/// list, because two files can give one list. A person set one list, so here it is one row.
pub(super) fn all(config: &ConfigView) -> Vec<ConfigRow> {
    let mut rows: Vec<ConfigRow> = Vec::new();
    // Its keys are in order, but `a[10]` stands before `a[2]` there.
    let mut entries: Vec<(usize, Vec<(usize, &ConfigRow)>)> = Vec::new();
    for row in &config.rows {
        let Some((key, at)) = entry(&row.key) else {
            rows.push(row.clone());
            continue;
        };
        match entries.iter_mut().find(|(list, _)| rows[*list].key == key) {
            Some((_, found)) => found.push((at, row)),
            None => {
                entries.push((rows.len(), vec![(at, row)]));
                rows.push(ConfigRow {
                    key: key.to_owned(),
                    ..row.clone()
                });
            }
        }
    }
    for (list, mut found) in entries {
        found.sort_by_key(|(at, _)| *at);
        rows[list] = joined(rows[list].key.clone(), &found);
    }
    rows.sort_by(|a, b| (!changed(a), &a.key).cmp(&(!changed(b), &b.key)));
    rows
}

/// The list and the place in it, of a key such as `target.api.command[2]`.
fn entry(key: &str) -> Option<(&str, usize)> {
    let (list, at) = key.strip_suffix(']')?.rsplit_once('[')?;
    Some((list, at.parse().ok()?))
}

/// A command reads as it is typed. Any other list has commas.
fn joined(key: String, entries: &[(usize, &ConfigRow)]) -> ConfigRow {
    let command = key.ends_with("command") || key.ends_with("wrap");
    let texts: Vec<String> = entries
        .iter()
        .map(|(_, row)| match row.value.as_str() {
            text if command => crate::copy::quote(text),
            text => text.to_owned(),
        })
        .collect();
    let hidden = entries.iter().any(|(_, row)| row.value == HIDDEN);
    let first = entries.first().map(|(_, row)| *row);
    ConfigRow {
        key,
        value: match hidden {
            true => HIDDEN.into(),
            false => texts.join(if command { " " } else { ", " }),
        },
        source: first.map_or_else(String::new, |row| row.source.clone()),
        overrides: entries
            .iter()
            .map(|(_, row)| row.overrides)
            .max()
            .unwrap_or(0),
    }
}

pub(super) fn value(row: &ConfigRow) -> String {
    match row.value.as_str() {
        HIDDEN => "hidden, maybe secret".into(),
        "true" => "yes".into(),
        "false" => "no".into(),
        "[]" | "{}" => "none".into(),
        "" => "empty".into(),
        bytes if row.key.ends_with("-bytes") && bytes.parse::<u64>().is_ok() => {
            fastgate_base::format::bytes(bytes.parse().unwrap_or(0))
        }
        // A value over several lines would break the row.
        value => value.split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

/// `fastgate.toml:3`, `~/.fastgate/fastgate.toml:4`, `default`.
pub(super) fn place(cx: &Cx<'_>, config: &ConfigView, row: &ConfigRow) -> String {
    let (file, line) = split(&row.source);
    let file = match file {
        BUILT_IN => "default".to_owned(),
        _ => match (file.strip_prefix("env "), file.strip_prefix("flag ")) {
            (Some(name), _) => format!("variable {name}"),
            (_, Some(name)) => format!("flag {name}"),
            _ => near(cx, config, file),
        },
    };
    line.map_or(file.clone(), |line| format!("{file}:{line}"))
}

/// The layer a setting comes from, by where its source is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Layer {
    /// fastgate's own default.
    Default,
    /// A variable or a flag of the command that read it.
    Given,
    /// The home's own `fastgate.toml`, for every project on the machine.
    Machine,
    /// A file of the project that it shares with everyone who works on it.
    Project,
    /// `fastgate.local.toml` or a file in `.fastgate/local/`, which a person keeps for
    /// themselves.
    Local,
}

impl Layer {
    pub(super) fn of(config: &ConfigView, row: &ConfigRow) -> Self {
        let (file, _) = split(&row.source);
        if file == BUILT_IN {
            return Self::Default;
        }
        if file.starts_with("env ") || file.starts_with("flag ") {
            return Self::Given;
        }
        // The loader names the project's own files from its root, and others in full.
        let root = config.root.to_string_lossy();
        let inside = match std::path::Path::new(file).is_relative() {
            true => Some(file),
            false => file
                .strip_prefix(root.as_ref())
                .and_then(|rest| rest.strip_prefix(['/', '\\'])),
        };
        match inside {
            None => Self::Machine,
            Some(rest) if is_local(rest) => Self::Local,
            Some(_) => Self::Project,
        }
    }
}

/// The personal files, which the loader reads after the project's own.
fn is_local(inside: &str) -> bool {
    let inside = inside.replace('\\', "/");
    inside == "fastgate.local.toml" || inside.starts_with(".fastgate/local/")
}

/// A file of the project by its name, another one from the home folder.
fn near(cx: &Cx<'_>, config: &ConfigView, file: &str) -> String {
    let root = config.root.to_string_lossy();
    let inside = file.strip_prefix(root.as_ref());
    let inside = inside.and_then(|rest| rest.strip_prefix(['/', '\\']));
    inside.map_or_else(|| cx.facts.names.path(file), str::to_owned)
}

/// The file and the line. The column is of no use to a person.
fn split(source: &str) -> (&str, Option<&str>) {
    let place = cause::place(source);
    match place.rsplit_once(':') {
        Some((file, line)) if place.len() < source.len() => (file, Some(line)),
        _ => (source, None),
    }
}
