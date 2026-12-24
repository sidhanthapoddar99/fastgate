//! The old thread numbers. fastgate finds the number of threads itself, so a config says only
//! whether a target can use more than one at once: `parallel`. An old `threads` is read as the word
//! it became: 1 is `false`, and more is `true`. A config may hold dozens of them, so one warning
//! speaks for all.

use super::super::LayerKind;
use super::duplicate_diag;
use crate::config::build::join::{is_wide_parallel_key, wide_parallel_tables};
use crate::config::load::layers::Found;
use crate::config::tree::source::Source;
use crate::config::tree::{Node, Value, join_key};
use fastgate_diag::{Diagnostic, codes};

/// The old key's name, and the one that took its place in the same table.
pub(in crate::config) const OLD: &str = "threads";
pub(in crate::config) const NEW: &str = "parallel";

/// The tables whose every entry takes the settings of a target.
const NAMED: [&str; 2] = ["target", "boundary"];

/// An old number that was read as the word, and where.
pub(in crate::config::load) struct Number {
    key: String,
    source: Source,
    layer: LayerKind,
}

/// The word an old number became. Anything else stays what it is, so the key's type check names it.
pub(in crate::config) fn word(number: &Value) -> Value {
    match number {
        Value::Integer(count) if *count > 0 => Value::Bool(*count > 1),
        other => other.clone(),
    }
}

/// `x.threads` as `x.parallel`, when the dotted key was such a number.
pub(super) fn today(key: &str) -> Option<String> {
    let table = key.strip_suffix(OLD)?.strip_suffix('.')?;
    let new = format!("{table}.{NEW}");
    let named = NAMED.iter().any(|top| {
        let name = table.strip_prefix(top);
        name.is_some_and(|name| name.len() > 1 && name.starts_with('.'))
    });
    (named || is_wide_parallel_key(&new)).then_some(new)
}

/// Reads every old number of `tree` as the word, in place.
pub(super) fn read(tree: &mut Node, layer: &LayerKind, found: &mut Found) {
    for table in tables(tree) {
        let at = |key| -> Vec<&str> { table.iter().map(String::as_str).chain([key]).collect() };
        let Some(mut entry) = tree.take(&at(OLD)) else {
            continue;
        };
        let dotted = |key| {
            let parts = at(key);
            parts
                .iter()
                .fold(String::new(), |all, part| join_key(&all, part))
        };
        entry.node.value = word(&entry.node.value);
        entry.node.original_key = Some(dotted(OLD));
        if let Some(own) = tree.entry(&at(NEW)) {
            let machine = matches!(layer, LayerKind::Global | LayerKind::Reserve);
            if !machine || own.node.value != entry.node.value {
                let (old, new) = (dotted(OLD), dotted(NEW));
                let twice = duplicate_diag(&new, &old, &entry.key_source, &new, &own.key_source);
                found.faults.push(twice);
            }
            continue;
        }
        found.numbers.push(Number {
            key: dotted(OLD),
            source: entry.key_source.clone(),
            layer: layer.clone(),
        });
        tree.put(&at(NEW), entry);
    }
}

/// Reads the old number of one `--set`, for the check that each of them passes on its own.
pub(in crate::config) fn read_one(set: &mut Node) {
    read(set, &LayerKind::Flags, &mut Found::default());
}

/// The old numbers of `tree`, each with the key that took its place.
pub(in crate::config) fn held(tree: &Node) -> Vec<(String, String)> {
    let tables = tables(tree).into_iter().filter_map(|table| {
        let own: Vec<&str> = table.iter().map(String::as_str).collect();
        tree.at(&own)?.table()?.entries.get(OLD)?;
        let dotted = own
            .iter()
            .fold(String::new(), |all, part| join_key(&all, part));
        Some((join_key(&dotted, OLD), join_key(&dotted, NEW)))
    });
    tables.collect()
}

/// Every table of `tree` that may hold the key: the settings of each target and boundary, and the
/// general ones.
fn tables(tree: &Node) -> Vec<Vec<String>> {
    let named = NAMED.into_iter().flat_map(|top| {
        let names = tree.at(&[top]).and_then(Node::table);
        let names = names.into_iter().flat_map(|table| table.entries.keys());
        names.map(move |name| vec![top.to_owned(), name.clone()])
    });
    let wide = wide_parallel_tables().map(|table| table.iter().map(|&part| part.into()).collect());
    named.chain(wide).collect()
}

/// The one warning for all of `numbers`, at the first of them.
pub(in crate::config::load) fn warning(numbers: &[Number]) -> Option<Diagnostic> {
    let first = numbers.first()?;
    let many = match numbers.len() {
        1 => String::new(),
        count => format!(" in {count} places"),
    };
    let what = format!(
        "`{OLD}` is now `{NEW}`{many}, because fastgate finds the number of threads itself; 1 is read as `{NEW} = false`, and more as `{NEW} = true`"
    );
    let warning = Diagnostic::warning(&codes::config::DEPRECATED_KEY, what);
    let warning = first.source.place(warning, &first.key);
    let layers: Vec<_> = numbers.iter().map(|number| &number.layer).collect();
    Some(by_hand(warning, &layers))
}

/// `warning` with what `fastgate config migrate` does not change of `layers`.
pub(super) fn by_hand(warning: Diagnostic, layers: &[&LayerKind]) -> Diagnostic {
    let by_hand = [
        (
            LayerKind::Global,
            "`fastgate config migrate --global` changes the machine's own file",
        ),
        (LayerKind::Extra, "change `fastgate.extra.json` by hand"),
        (LayerKind::Flags, "give `--set` the new key by hand"),
    ];
    let told = by_hand
        .into_iter()
        .filter(|(layer, _)| layers.contains(&layer));
    told.fold(warning, |warning, (_, note)| warning.note(note))
}
