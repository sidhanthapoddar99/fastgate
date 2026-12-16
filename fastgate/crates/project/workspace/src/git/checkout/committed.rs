//! One tree query for the exact regular files in HEAD. Neither the index nor
//! checkout filters decide what a project committed.

use crate::git::{Repo, run::git};
use fastgate_base::{forbidden, path::checkout_label, secret::is_secret_name};
use std::collections::BTreeMap;
use std::path::Path;

impl Repo {
    /// Object IDs of regular files in HEAD, keyed by the exact paths requested
    /// relative to this project. Missing paths, links and directories have no ID.
    pub fn committed_blobs(&self, paths: &[String]) -> Result<BTreeMap<String, String>, String> {
        let mut names = Vec::with_capacity(paths.len());
        for relative in paths {
            let path = format!("{}{relative}", self.prefix);
            if !checkout_label(&path)
                || forbidden(Path::new(&path))
                || path.split('/').any(is_secret_name)
            {
                return Err("expected a non-secret file relative to the project".into());
            }
            names.push(path);
        }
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
}

fn regular_blob(line: &str) -> Option<(&str, &str)> {
    let (fields, path) = line.split_once('\t')?;
    let mut words = fields.split_ascii_whitespace();
    if !matches!(words.next()?, "100644" | "100755") || words.next()? != "blob" {
        return None;
    }
    let id = words.next()?;
    if words.next().is_some()
        || !matches!(id.len(), 40 | 64)
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some((path, id))
}
