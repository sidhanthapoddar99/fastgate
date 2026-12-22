//! The one old key whose value changes with its name: the switch of the old Rust builds cleanup is
//! now a number of days. Both keys stand in one table, so the change stays on the key's own line.

use super::scan::strip_bom;
use super::verify::verify_one_key;
use crate::config::edit::edited_at;
use crate::config::load::migrate::{OLD_BUILDS_SWITCH, Switched, parts, switched};
use crate::config::tree::toml_doc;
use fastgate_diag::{Diagnostic, codes};
use std::path::Path;

/// The global file's text with the new key in place of the old switch, or `None` when it has no
/// switch. A pair of keys that disagree is `FG2034`.
pub(super) fn without_switch(raw: &str, shown: &str) -> Result<Option<String>, Vec<Diagnostic>> {
    let (has_bom, body) = strip_bom(raw);
    let (tree, faults) = toml_doc::parse_partial(body, Path::new(shown))?;
    if !faults.is_empty() {
        return Err(faults);
    }
    let Some(to) = switched(&tree) else {
        return Ok(None);
    };
    let to = to.map_err(|twice| vec![twice])?;
    let new = changed(body, &to).and_then(|new| verify_one_key(body, &new).map(|()| new));
    let new = new.map_err(|why| {
        let (old, new) = OLD_BUILDS_SWITCH;
        let why = format!("cannot safely migrate {shown} ({why}); nothing was written");
        let by_hand = format!("move by hand: {old} -> {new}");
        vec![Diagnostic::error(&codes::cli::INTERNAL, why).note(by_hand)]
    })?;
    Ok(Some(if has_bom {
        format!("\u{feff}{new}")
    } else {
        new
    }))
}

fn changed(body: &str, to: &Switched) -> Result<String, String> {
    let (old, new) = OLD_BUILDS_SWITCH;
    let missing = || format!("`{old}` was not found");
    let (old, new) = (parts(old), parts(new));
    let doc = toml_edit::Document::parse(body).map_err(|e| e.to_string())?;
    let table = doc.get(old[0]).ok_or_else(missing)?;
    let entry = table.as_table_like().and_then(|t| t.get_key_value(old[1]));
    let spans = entry.and_then(|(key, item)| Some((key.span()?, item.span()?)));
    let (key, value) = spans.ok_or_else(missing)?;
    let (before, between, after) = (
        &body[..key.start],
        &body[key.end..value.start],
        &body[value.end..],
    );
    Ok(match to {
        Switched::Off => format!("{before}{}{between}0{after}", new[1]),
        Switched::Same => format!("{before}{}{}", new[1], &body[key.end..]),
        Switched::Dropped if table.is_inline_table() => edited_at(body, &old, None)?,
        Switched::Dropped => {
            let line = before.rfind('\n').map_or(0, |end| end + 1);
            let (rest, below) = after.split_at(after.find('\n').map_or(after.len(), |at| at + 1));
            // A comment after the value stays, on the line that the key leaves.
            let rest = rest.trim_start();
            format!("{}{rest}{below}", &body[..line])
        }
    })
}
