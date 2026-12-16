//! Read one exact project file from a commit. Neither the index nor checkout filters decide
//! what a project has committed.

use crate::git::{Repo, run::git};
use fastgate_base::{forbidden, path::checkout_label, secret::is_secret_name};
use std::path::Path;

impl Repo {
    /// Raw bytes of a regular file at HEAD, relative to the project. Read by object ID after
    /// checking mode and size, so a concurrent checkout cannot substitute a different blob.
    pub fn committed_file(&self, relative: &str, limit: usize) -> Result<Vec<u8>, String> {
        let path = format!("{}{relative}", self.prefix);
        if !checkout_label(&path)
            || forbidden(Path::new(&path))
            || path.split('/').any(is_secret_name)
        {
            return Err("expected a non-secret file relative to the project".into());
        }
        let read = |args: &[&str]| {
            git(&self.top, args, &[])
                .map(|ran| ran.stdout)
                .map_err(|why| why.cause)
        };
        let tree = read(&[
            "--no-replace-objects",
            "--literal-pathspecs",
            "ls-tree",
            "-lz",
            "HEAD",
            "--",
            &path,
        ])?;
        let (id, size) = regular_blob(&tree, &path)
            .ok_or_else(|| format!("`{relative}` is no regular file in HEAD"))?;
        if size > limit {
            return Err(format!("`{relative}` in HEAD exceeds {limit} bytes"));
        }
        let bytes = read(&["--no-replace-objects", "cat-file", "blob", id])?;
        if bytes.len() != size {
            return Err(format!("`{relative}` in HEAD has an unexpected size"));
        }
        Ok(bytes)
    }
}

/// Exactly one NUL-terminated record with this path, a regular file mode and a full object ID.
fn regular_blob<'a>(tree: &'a [u8], path: &str) -> Option<(&'a str, usize)> {
    let line = std::str::from_utf8(tree).ok()?.strip_suffix('\0')?;
    let (fields, found) = line.split_once('\t')?;
    let mut words = fields.split_ascii_whitespace();
    if found != path || !matches!(words.next()?, "100644" | "100755") || words.next()? != "blob" {
        return None;
    }
    let id = words.next()?;
    let size = words.next()?.parse().ok()?;
    if words.next().is_some()
        || !matches!(id.len(), 40 | 64)
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some((id, size))
}
