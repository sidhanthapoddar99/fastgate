//! The spelling shared by literal paths and the fixed prefixes of file globs.

use std::path::{Path, PathBuf};

pub(crate) fn expand(
    root: &Path,
    home: Option<&Path>,
    text: &str,
) -> Result<PathBuf, &'static str> {
    validate(text)?;
    if text == "~" || text.starts_with("~/") {
        let home = home
            .filter(|dir| dir.is_absolute())
            .ok_or("the user's absolute home folder could not be resolved")?;
        let suffix = text.get(2..).unwrap_or_default().trim_start_matches('/');
        return Ok(home.join(suffix));
    }
    Ok(root.join(text))
}

/// The syntax a layer can verify without reading the filesystem.
pub(crate) fn validate(text: &str) -> Result<(), &'static str> {
    if text.is_empty() || text.contains('\0') {
        return Err("a path must be nonempty and contain no NUL");
    }
    if text.contains('$') {
        return Err("variables are not allowed in a path");
    }
    if text.starts_with('~') && text != "~" && !text.starts_with("~/") {
        return Err("use ~ or ~/ for the user's own home");
    }
    Ok(())
}

pub(crate) fn is_glob(part: &str) -> bool {
    part.contains(['*', '?', '[', '{'])
}
