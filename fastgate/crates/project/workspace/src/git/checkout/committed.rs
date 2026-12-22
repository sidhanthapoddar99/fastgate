//! Verify regular files in HEAD, including the form Git checks out after conversion.

use crate::git::{
    Repo,
    run::{git, git_input},
};
use fastgate_base::{forbidden, path::checkout_label};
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
        let blobs = self.regular_blobs("HEAD", &names)?.into_iter();
        let own = |(path, id): (String, String)| {
            let own = path.strip_prefix(&self.prefix)?;
            Some((own.to_owned(), id))
        };
        Ok(blobs.filter_map(own).collect())
    }

    /// Object IDs of the regular files among `names` in `tree`, by their paths in the checkout.
    /// Missing paths, links and directories have no ID.
    fn regular_blobs(
        &self,
        tree: &str,
        names: &[String],
    ) -> Result<BTreeMap<String, String>, String> {
        if names.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut args = vec![
            "--no-replace-objects",
            "--literal-pathspecs",
            "ls-tree",
            "-z",
            tree,
            "--",
        ];
        args.extend(names.iter().map(String::as_str));
        let tree = git(&self.top, &args, &[]).map_err(|why| why.cause)?;
        let text = std::str::from_utf8(&tree.stdout).map_err(|why| why.to_string())?;
        let mut blobs = BTreeMap::new();
        for line in text.split_terminator('\0') {
            if let Some((path, id)) = regular_blob(line)
                && names.iter().any(|name| name == path)
            {
                blobs.insert(path.to_owned(), id.to_owned());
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
        let names = paths
            .iter()
            .map(|path| self.declaration_path(path))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let blobs = self.regular_blobs(base, &names).ok()?;
        let ids: Vec<&String> = names
            .iter()
            .map(|name| blobs.get(name))
            .collect::<Option<_>>()?;
        let input: String = ids.iter().map(|id| format!("{id}\n")).collect();
        // Keep the complete request within a pipe before Git starts returning large files.
        if input.len() > 4096 {
            return None;
        }
        // Git's own format and line ends, because an older Git stops at a word it does not know.
        let args = ["--no-replace-objects", "cat-file", "--batch"];
        let answer = git_input(&self.top, &args, &[], input.as_bytes()).ok()?;
        let mut left = answer.stdout.as_slice();
        let mut result = Vec::with_capacity(ids.len());
        for id in ids {
            let (body, rest) = batched_blob(left, id)?;
            result.push(std::str::from_utf8(body).ok()?.to_owned());
            left = rest;
        }
        left.is_empty().then_some(result)
    }

    /// The path in the checkout of a config or ignore file that the loader read, given by its path in
    /// the project. A folder may have any name, such as `api-key`, because only the files that no
    /// command may read are refused.
    fn declaration_path(&self, relative: &str) -> Result<String, String> {
        let path = format!("{}{relative}", self.prefix);
        if !checkout_label(&path) || forbidden(Path::new(&path)) {
            return Err("expected a readable file relative to the project".into());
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

/// The contents of the blob `id`, which `answer` of `git cat-file --batch` starts with, and the rest
/// of the answer.
fn batched_blob<'a>(answer: &'a [u8], id: &str) -> Option<(&'a [u8], &'a [u8])> {
    let end = answer.iter().position(|&byte| byte == b'\n')?;
    let head = std::str::from_utf8(&answer[..end]).ok()?;
    let size: usize = head
        .strip_prefix(id)?
        .strip_prefix(" blob ")?
        .parse()
        .ok()?;
    let (body, rest) = answer[end + 1..].split_at_checked(size)?;
    Some((body, rest.strip_prefix(b"\n")?))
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
