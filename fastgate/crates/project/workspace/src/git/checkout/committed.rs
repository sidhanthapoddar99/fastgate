//! Verify regular files in HEAD, including the form Git checks out after conversion.

use crate::git::{
    Repo,
    run::{git, git_input},
};
use fastgate_base::{forbidden, path::checkout_label, secret::is_secret_name};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

impl Repo {
    /// Object IDs of regular files in HEAD, keyed by the exact paths requested
    /// relative to this project. Missing paths, links and directories have no ID.
    pub fn committed_blobs(&self, paths: &[String]) -> Result<BTreeMap<String, String>, String> {
        let names = paths
            .iter()
            .map(|name| self.declaration_path(name))
            .collect::<Result<Vec<_>, _>>()?;
        if names.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut args = vec![
            "--no-replace-objects",
            "--literal-pathspecs",
            "ls-tree",
            "-z",
            "HEAD",
            "--",
        ];
        args.extend(names.iter().map(String::as_str));
        let tree = git(&self.top, &args, &[]).map_err(|why| why.cause)?;
        let text = std::str::from_utf8(&tree.stdout).map_err(|why| why.to_string())?;
        let mut blobs = BTreeMap::new();
        for line in text.split_terminator('\0') {
            if let Some((path, id)) = regular_blob(line)
                && let Some(own) = path.strip_prefix(&self.prefix)
                && paths.iter().any(|name| name == own)
            {
                blobs.insert(own.to_owned(), id.to_owned());
            }
        }
        Ok(blobs)
    }

    /// Read a batch of tracked TOML declarations at an already resolved comparison base.
    /// Missing or unreadable evidence leaves the caller's ordinary wide selection intact.
    pub fn declarations_at(&self, base: &str, paths: &[&str]) -> Option<Vec<String>> {
        if paths.is_empty() || !valid_id(base) {
            return None;
        }
        let mut input = String::new();
        for path in paths {
            input.push_str(&format!("{base}:{}\0", self.declaration_path(path).ok()?));
        }
        // Keep the complete request within a pipe before Git starts returning large files.
        if input.len() > 4096 {
            return None;
        }
        let args = [
            "--no-replace-objects",
            "cat-file",
            "--batch=%(objectmode) %(objecttype) %(objectname)\t%(objectsize)",
            "-Z",
        ];
        let answer = git_input(&self.top, &args, &[], input.as_bytes()).ok()?;
        let mut records = answer.stdout.split(|&b| b == 0);
        let mut result = Vec::with_capacity(paths.len());
        for _ in paths {
            let head = std::str::from_utf8(records.next()?).ok()?;
            let (len, _) = regular_blob(head)?;
            let body = records.next()?;
            if len.parse::<usize>().ok()? != body.len() {
                return None;
            }
            result.push(std::str::from_utf8(body).ok()?.to_owned());
        }
        (records.next() == Some(&[][..]) && records.next().is_none()).then_some(result)
    }

    fn declaration_path(&self, relative: &str) -> Result<String, String> {
        let path = format!("{}{relative}", self.prefix);
        if !checkout_label(&path)
            || forbidden(Path::new(&path))
            || path.split('/').any(is_secret_name)
        {
            return Err("expected a non-secret file relative to the project".into());
        }
        Ok(path)
    }

    /// One conversion for all regular blobs whose raw IDs did not match.
    /// The object IDs come from the original HEAD look, even if the index moves.
    pub fn converted_declarations(
        &self,
        layers: &BTreeMap<String, (String, &[u8])>,
    ) -> Result<BTreeSet<String>, String> {
        if layers.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut input = String::new();
        for (name, (id, _)) in layers {
            if !valid_id(id) {
                return Err("invalid declaration blob ID".into());
            }
            let path = self.declaration_path(name)?;
            input.push_str(&format!("{id} {path}\0"));
        }
        let args = [
            "--no-replace-objects",
            "cat-file",
            "--batch",
            "--filters",
            "-Z",
        ];
        let output =
            git_input(&self.top, &args, &[], input.as_bytes()).map_err(|error| error.cause)?;
        let mut matched = BTreeSet::new();
        // The reported size may be the unfiltered blob size. A TOML document
        // has no NUL bytes, so use Git's record delimiters and verify each ID.
        let mut records = output.stdout.split(|byte| *byte == 0);
        let bad = "could not verify Git checkout conversion";
        for (name, (id, bytes)) in layers {
            let header = records.next().ok_or(bad)?;
            if !header.starts_with(format!("{id} blob ").as_bytes()) {
                return Err(bad.into());
            }
            if records.next().ok_or(bad)? == *bytes {
                matched.insert(name.clone());
            }
        }
        if records.next() != Some(&[][..]) || records.next().is_some() {
            return Err(bad.into());
        }
        Ok(matched)
    }
}

fn regular_blob(line: &str) -> Option<(&str, &str)> {
    let (fields, path) = line.split_once('\t')?;
    let mut words = fields.split_ascii_whitespace();
    if !matches!(words.next()?, "100644" | "100755") || words.next()? != "blob" {
        return None;
    }
    let id = words.next()?;
    if words.next().is_some() || !valid_id(id) {
        return None;
    }
    Some((path, id))
}

fn valid_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}
