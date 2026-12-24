//! The old `[share]`. No other key took its place, so the whole table goes.

use super::super::scan::strip_bom;
use super::super::verify::{verify_comments, without_empty_tables};
use super::{To, rewritten};
use crate::config::load::migrate::share::OLD;
use crate::config::tree::toml_doc;
use fastgate_diag::{Diagnostic, codes};
use serde_json::Value as Json;
use std::path::Path;
use toml_edit::{Document, Item};

/// The file's text without the table, or `None` when it holds none. Its comments stay, because one
/// above or below it may speak of something else.
pub(in crate::config::migrate) fn without_share(
    raw: &str,
    shown: &str,
) -> Result<Option<String>, Vec<Diagnostic>> {
    let (bom, body) = strip_bom(raw);
    let (tree, faults) = toml_doc::parse_partial(body, Path::new(shown))?;
    if !faults.is_empty() {
        return Err(faults);
    }
    if tree.entry(&[OLD]).is_none() {
        return Ok(None);
    }
    let new = without(body).and_then(|new| proved(&tree.to_json(), body, new));
    let new = new.map_err(|why| {
        let why = format!("cannot safely migrate {shown} ({why}); nothing was written");
        let by_hand = format!("take the table `[{OLD}]` out by hand");
        vec![Diagnostic::error(&codes::cli::INTERNAL, why).note(by_hand)]
    })?;
    Ok(Some(if bom { format!("\u{feff}{new}") } else { new }))
}

fn without(body: &str) -> Result<String, String> {
    let mut new = body.to_owned();
    loop {
        let doc = Document::parse(new.as_str()).map_err(|e| e.to_string())?;
        let Some(held) = doc.get(OLD) else {
            return Ok(new);
        };
        let key = held.as_table_like().map(|table| {
            let mut keys = table.iter().map(|(key, _)| key.to_owned());
            keys.next()
        });
        new = match key {
            Some(Some(key)) => rewritten(&new, &[OLD, &key], &To::Gone)?,
            // Only the header of the table is left, because a comment stands beside it.
            Some(None) if held.is_table() => without_header(&new, held)?,
            _ => rewritten(&new, &[OLD], &To::Gone)?,
        };
    }
}

fn without_header(body: &str, held: &Item) -> Result<String, String> {
    let header = held.span().ok_or("its header was not found")?;
    let rest = &body[header.end..];
    let (told, below) = rest.split_at(rest.find('\n').map_or(rest.len(), |at| at + 1));
    Ok(format!(
        "{}{}{below}",
        &body[..header.start],
        told.trim_start()
    ))
}

/// `new`, when it holds all other settings of `held` and every comment of `body`.
fn proved(held: &Json, body: &str, new: String) -> Result<String, String> {
    let mut wanted = held.clone();
    wanted.as_object_mut().map(|top| top.remove(OLD));
    let got = toml_doc::parse(&new, Path::new(""));
    let got = got.map_err(|_| "the changed text is no TOML")?.to_json();
    if without_empty_tables(got) != without_empty_tables(wanted) {
        return Err("the changed text would hold other settings".to_owned());
    }
    verify_comments(body, &new)?;
    Ok(new)
}
