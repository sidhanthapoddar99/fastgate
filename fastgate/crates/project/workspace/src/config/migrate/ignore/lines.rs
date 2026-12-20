//! Project cache names become literal Git ignore lines. A previously effective
//! exception needs its ignored parents reopened before Git can reach the child.

use super::layout;
use crate::config::{FastIgnore, load::FASTIGNORE};
use crate::git::{Repo, in_a_checkout};
use std::{collections::BTreeMap, path::Path};
use toml_edit::{Decor, DocumentMut, Item, Table};

#[derive(Default)]
pub(super) struct Rules {
    exclude: Option<Vec<String>>,
    include: Option<Vec<String>>,
}

impl Rules {
    pub(super) fn changed(&self) -> bool {
        self.exclude.is_some() || self.include.is_some()
    }

    /// Moves the old cache keys out of `doc` and returns the comments that went with them: on
    /// each key and inside its value, and on the `[cache]` table when the move leaves it empty,
    /// because the values now live in `.fastignore` and the table says nothing more.
    pub(super) fn take(
        &mut self,
        doc: &mut DocumentMut,
        path: &Path,
    ) -> Result<Vec<String>, String> {
        let Some(cache) = doc.get_mut("cache").and_then(Item::as_table_like_mut) else {
            return Ok(Vec::new());
        };
        let mut dropped = Vec::new();
        for (key, list) in [
            ("exclude", &mut self.exclude),
            ("include-ignored", &mut self.include),
        ] {
            let mut own = Vec::new();
            if let Some(name) = cache.key(key) {
                comments(&mut own, &[name.leaf_decor()], "");
            }
            let Some(entry) = cache.remove(key) else {
                continue;
            };
            if list.is_some() {
                return Err(format!(
                    "multiple `cache.{key}` settings, including {}; keep the effective one before migrating",
                    path.display()
                ));
            }
            comments(&mut own, &[], &entry.to_string());
            dropped.extend(own);
            let bad = || format!("`cache.{key}` must be a list of names");
            let mut items = Vec::new();
            for value in entry.as_array().ok_or_else(bad)? {
                items.push(value.as_str().ok_or_else(bad)?.to_owned());
            }
            *list = Some(items);
        }
        if !dropped.is_empty() || self.changed() {
            emptied(doc, &mut dropped);
        }
        Ok(dropped)
    }

    pub(super) fn convert(self, root: &Path, start: &str, legacy: bool) -> Result<String, String> {
        let mut text = String::new();
        for line in start.split_inclusive('\n') {
            if legacy && let Some(pattern) = line.strip_prefix('!') {
                reopen(&mut text, pattern.trim_end_matches(['\r', '\n']))?;
            }
            text.push_str(line);
        }
        let before = parsed(&text)?;
        for name in self.exclude.iter().flatten() {
            if matches!(name.as_str(), "" | "." | "..") || name.contains('/') {
                return Err(format!(
                    "`cache.exclude` needs a literal name, found `{name}`"
                ));
            }
            append(&mut text, &literal(name)?);
        }
        for glob in self.include.iter().flatten() {
            let glob = glob.trim_end_matches('/');
            crate::select::matcher::project_glob(glob)?;
            for line in layout::lines(glob)? {
                reopen(&mut text, &line)?;
                append(&mut text, &format!("!{line}"));
            }
        }
        let rules = parsed(&text)?;
        if self.exclude.is_some() {
            preserve_tracked(root, &before, &rules, &mut text)?;
        }
        Ok(text)
    }
}

pub(super) fn parsed(text: &str) -> Result<FastIgnore, String> {
    FastIgnore::parse(BTreeMap::from([(FASTIGNORE.to_owned(), text.to_owned())]))
}

/// Removes a `[cache]` table that holds nothing more, with the comments on its header.
fn emptied(doc: &mut DocumentMut, dropped: &mut Vec<String>) {
    let empty = doc
        .get("cache")
        .and_then(Item::as_table_like)
        .is_some_and(|cache| cache.is_empty());
    if !empty {
        return;
    }
    if let Some((name, item)) = doc.as_table_mut().remove_entry("cache") {
        let own = item.as_table().map(Table::decor);
        let decors: Vec<&Decor> = [Some(name.leaf_decor()), own]
            .into_iter()
            .flatten()
            .collect();
        comments(dropped, &decors, "");
    }
}

/// Adds the comments in `decors` and `text` to `out`.
fn comments(out: &mut Vec<String>, decors: &[&Decor], text: &str) {
    let raw = |part: Option<&toml_edit::RawString>| {
        part.and_then(toml_edit::RawString::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let mut all = String::new();
    for decor in decors {
        all.push_str(&raw(decor.prefix()));
        all.push('\n');
        all.push_str(&raw(decor.suffix()));
        all.push('\n');
    }
    all.push_str(text);
    let found = super::super::scan::extract_comments(&all);
    out.extend(found.into_iter().map(|(_, comment)| comment.to_owned()));
}

fn append(text: &mut String, line: &str) {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(line);
    text.push('\n');
}

/// Keep a path that a bare cache name spared because it was in the Git index.
fn preserve_tracked(
    root: &Path,
    before: &FastIgnore,
    rules: &FastIgnore,
    text: &mut String,
) -> Result<(), String> {
    if !in_a_checkout(root) {
        return Ok(());
    }
    let tracked = Repo::open(root)
        .and_then(|repo| repo.tracked())
        .map_err(|why| why.cause.clone())?;
    let mut parents = std::collections::BTreeSet::new();
    let mut restored = Vec::new();
    for file in &tracked {
        let path = Path::new(file);
        if !rules.skips(path, false) || before.skips(path, false) {
            continue;
        }
        for (end, _) in file.match_indices('/') {
            let folder = &file[..end];
            if parents.insert(folder) && rules.skips(Path::new(folder), true) {
                open_folder(text, &literal(folder)?);
            }
        }
        append(text, &format!("!/{}", literal(file)?));
        restored.push(path);
    }
    let migrated = parsed(text)?;
    if let Some(file) = restored
        .into_iter()
        .find(|path| migrated.skips(path, false))
    {
        return Err(format!(
            "could not preserve tracked input `{}`",
            file.display()
        ));
    }
    Ok(())
}

/// Backslash-quote Git metacharacters and the spaces at the end of a line.
fn literal(name: &str) -> Result<String, String> {
    if name.contains(['\r', '\n', '\0']) {
        return Err(format!("cannot write {name:?} on one ignore line"));
    }
    let mut line = String::new();
    for c in name.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') || line.is_empty() && matches!(c, '#' | '!') {
            line.push('\\');
        }
        line.push(c);
    }
    if line.ends_with(' ') {
        line.insert(line.len() - 1, '\\');
    }
    Ok(line)
}

fn open_folder(text: &mut String, folder: &str) {
    if folder.ends_with("/**") {
        // Every file stays excluded, but the final exception can reach any depth.
        append(text, &format!("/{folder}"));
        append(text, &format!("!/{folder}/"));
    } else {
        append(text, &format!("!/{folder}/"));
        append(text, &format!("/{folder}/*"));
    }
}

fn reopen(text: &mut String, pattern: &str) -> Result<(), String> {
    let path = pattern.trim_matches('/');
    if !path.contains('/') || text.is_empty() {
        return Ok(());
    }
    let rules = parsed(text)?;
    let mut reopening = false;
    for (cut, _) in path.match_indices('/') {
        let parent = &path[..cut];
        if !reopening && !rules.skips(Path::new(parent), true) {
            continue;
        }
        // Under an excluded parent all descendants were already hidden. Else
        // reopening a wildcard could hide siblings that used to be inputs.
        if !reopening && parent.contains(['*', '?', '[', '\\']) {
            return Err(format!(
                "reopen the wildcard parent of `{pattern}` before migrating"
            ));
        }
        open_folder(text, parent);
        reopening = true;
    }
    Ok(())
}
