//! A boundary's key that `fastgate.toml` points at its settings file: the value lives in that
//! file, so the file changes, never the TOML beside it, and a key is never written in both.
//! Removing the value removes the pointer too, so neither is left reading nothing.

use super::{current, in_force, outside, saved, would_not_start};
use crate::config::catalogue::walk::Leaf;
use crate::config::catalogue::{Layer, Places, Saved};
use crate::config::edit;
use crate::config::load::{self, LoadOptions, settings_file};
use std::path::{Path, PathBuf};

/// Changes the key in `settings`, the boundary's settings file, after the loader has read the
/// changed files; nothing is written when it would refuse them or when nothing changes.
pub(super) fn save(
    options: &LoadOptions,
    places: &Places,
    layer: Layer,
    (leaf, key): (&Leaf, &str),
    settings: &Path,
    to: Option<toml_edit::Value>,
) -> Result<Saved, String> {
    if layer != Layer::Project {
        return Err(format!(
            "`{key}` is kept in {}, which only fastgate.toml may point at; change it on the \
             Project page",
            shown(places, settings)
        ));
    }
    let last = leaf.path.last().map_or("", String::as_str);
    let old = current(settings, Layer::Project)?;
    let mut given = vec![(
        settings.to_path_buf(),
        changed_text(&old, last, to.as_ref())?,
    )];
    if to.is_none() {
        given.push(unpointed(places, &leaf.path, key)?);
    }
    if given.len() == 1 && given[0].1 == old {
        let in_force = in_force(options, places, layer, leaf)?;
        return Ok(saved(settings.to_path_buf(), false, in_force));
    }
    load::load_given(options, given.clone()).map_err(would_not_start)?;
    for (file, text) in &given {
        // A write whose folder flush failed has still landed, so it is not tried again.
        let _landed =
            fastgate_base::fs::atomic::write(file, text.as_bytes()).map_err(|d| d.to_string())?;
    }
    let in_force = in_force(options, places, layer, leaf)?;
    Ok(saved(settings.to_path_buf(), true, in_force))
}

/// The settings file's text with the key's list section or `[settings]` line changed.
fn changed_text(old: &str, key: &str, to: Option<&toml_edit::Value>) -> Result<String, String> {
    if settings_file::LISTS.contains(&key) {
        let items = to.map(items).transpose()?;
        return settings_file::write::with_list(old, key, items.as_deref());
    }
    let value = to.map(|v| v.to_string().trim().to_owned());
    Ok(settings_file::write::with_setting(
        old,
        key,
        value.as_deref(),
    ))
}

/// A list's patterns, one per line of its section.
fn items(value: &toml_edit::Value) -> Result<Vec<String>, String> {
    let toml_edit::Value::Array(items) = value else {
        return Err("a list is written one pattern per line".to_owned());
    };
    let text = |item: &toml_edit::Value| item.as_str().map(str::to_owned);
    let each = items
        .iter()
        .map(|i| text(i).ok_or("each pattern is text".to_owned()));
    each.collect()
}

/// `fastgate.toml` without the key's pointer. When the pointer stands in an include, that file is
/// the one to change, so the removal is refused with where to look.
fn unpointed(places: &Places, path: &[String], key: &str) -> Result<(PathBuf, String), String> {
    let file = places
        .file(Layer::Project)
        .ok_or_else(|| outside(Layer::Project))?;
    let old = current(&file, Layer::Project)?;
    let steps: Vec<&str> = path.iter().map(String::as_str).collect();
    let new = edit::edited_at(&old, &steps, None)?;
    if new == old {
        return Err(format!(
            "`{key}` is pointed at its settings file from an include of fastgate.toml; remove it \
             there and in the settings file"
        ));
    }
    Ok((file, new))
}

/// The file from the project's root.
fn shown(places: &Places, file: &Path) -> String {
    let root = places.root.as_deref();
    let inside = root.and_then(|root| file.strip_prefix(root).ok());
    inside.unwrap_or(file).display().to_string()
}
