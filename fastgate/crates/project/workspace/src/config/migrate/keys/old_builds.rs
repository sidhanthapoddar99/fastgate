//! The one old key whose value changes with its name: the switch of the old Rust builds cleanup is
//! now a number of days. Both keys stand in one table, so the change stays on the key's own line.

use super::super::scan::strip_bom;
use super::super::verify::verify_one_key;
use super::{To, rewritten};
use crate::config::load::migrate::{OLD_BUILDS_SWITCH, Switched, parts, switched};
use crate::config::tree::toml_doc;
use fastgate_diag::{Diagnostic, codes};
use std::path::Path;

/// The global file's text with the new key in place of the old switch, or `None` when it has no
/// switch. A pair of keys that disagree is `FG2034`.
pub(in crate::config::migrate) fn without_switch(
    raw: &str,
    shown: &str,
) -> Result<Option<String>, Vec<Diagnostic>> {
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
    let (old, name) = (parts(old), parts(new)[1]);
    let to = match to {
        Switched::Off => To::Set { name, value: "0" },
        Switched::Same => To::Name(name),
        Switched::Dropped => To::Gone,
    };
    rewritten(body, &old, &to)
}
