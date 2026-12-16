//! A setting's value and the place it comes from, as a person reads them.

use crate::catalogue::{Entry, From, Held, Kind, Layer};
use crate::cx::Cx;
use fastgate_status::ConfigRow;

/// The source the status document gives a value that nobody set.
const BUILT_IN: &str = "built-in default";

/// Whether someone set a row of the status document's settings.
pub(crate) fn changed(row: &ConfigRow) -> bool {
    row.source != BUILT_IN
}

/// Where a value comes from, in a word or two: `global`, `project local`, `default`,
/// `FASTGATE_TIER`, `--set`, or another file of the project by its name.
pub(super) fn from(cx: &Cx<'_>, root: Option<&str>, held: &Held) -> String {
    match &held.from {
        From::Default => "default".to_owned(),
        From::Layer(layer) => layer.name().to_owned(),
        From::Env(name) | From::Flag(name) => name.clone(),
        From::Other => file(cx, root, &held.file),
    }
}

/// A file by its name inside the project, another one from the home folder. The line is of no
/// use in a word.
pub(super) fn file(cx: &Cx<'_>, root: Option<&str>, file: &str) -> String {
    let file = match file.rsplit_once(':') {
        Some((path, line)) if line.chars().all(|c| c.is_ascii_digit()) => path,
        _ => file,
    };
    let inside = crate::catalogue::inside(root, file);
    inside.map_or_else(|| cx.facts.names.path(file), str::to_owned)
}

/// The key without the table its group names: `timeout` in the box `target web`.
pub(super) fn short(entry: &Entry) -> &str {
    let table = entry.group.replace(' ', ".");
    entry
        .key
        .strip_prefix(table.as_str())
        .and_then(|rest| rest.strip_prefix('.'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(&entry.key)
}

/// A group's name as a box's title: `Target web`.
pub(super) fn title(group: &str) -> String {
    let mut chars = group.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// Whether someone set it anywhere, so it stands out from what nobody changed.
pub(super) fn is_set(entry: &Entry) -> bool {
    !entry.set.is_empty()
}

/// How many places beside the one in force set it too.
pub(super) fn overridden(entry: &Entry) -> usize {
    entry.set.len().saturating_sub(1)
}

/// The words in the place of a value the view does not edit: the file to edit it in.
pub(super) fn elsewhere(cx: &Cx<'_>, root: Option<&str>, entry: &Entry, layer: Layer) -> String {
    let file = entry
        .at(layer)
        .map(|held| held.file.clone())
        .or_else(|| layer_file(cx, layer))
        .unwrap_or_default();
    format!("edit in {}", self::file(cx, root, &file))
}

/// The file a layer writes, from the catalogue.
pub(super) fn layer_file(cx: &Cx<'_>, layer: Layer) -> Option<String> {
    let crate::cx::Catalogued::Read(catalogue) = cx.catalogue else {
        return None;
    };
    let found = catalogue.files.iter().find(|(l, _)| *l == layer);
    found.map(|(_, file)| file.clone())
}

/// Whether the view can change it at all.
pub(super) fn editable(entry: &Entry) -> bool {
    entry.kind != Kind::Other && !entry.layers.is_empty()
}

#[cfg(test)]
mod tests {
    use crate::catalogue::readable as value;

    #[test]
    fn a_value_reads_as_a_person_says_it() {
        assert_eq!(value("a", "true"), "yes");
        assert_eq!(value("a", "\"4m\""), "4m");
        assert_eq!(value("a", "[\"a, b\", \"c\"]"), "a, b, c");
        assert_eq!(
            value("target.x.command", "[\"cargo\", \"test\"]"),
            "cargo test"
        );
        assert_eq!(value("a", "[]"), "none");
        assert_eq!(value("a", "8"), "8");
    }
}
