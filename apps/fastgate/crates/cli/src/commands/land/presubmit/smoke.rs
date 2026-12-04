//! Read exact native case IDs from a regular project file.

use fastgate_config::de::Sourced;
use fastgate_diag::{Result, codes};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(super) fn read(root: &Path, smoke: &Sourced<String>) -> Result<(PathBuf, Vec<String>)> {
    let refuse = |why: String| smoke.diagnostic(&codes::config::BAD_VALUE, why);
    let declared = Path::new(&smoke.value);
    let path = root.join(declared);
    if fastgate_tree::forbidden(&path) {
        return Err(refuse("a smoke list cannot read a protected path".into()).into());
    }
    let file = path.canonicalize().map_err(|why| {
        refuse(format!(
            "cannot resolve smoke list `{}`: {why}",
            smoke.value
        ))
    })?;
    if !file.starts_with(root) || fastgate_tree::forbidden(&file) {
        return Err(refuse("a smoke list must resolve inside the project".into()).into());
    }
    let bytes = fastgate_home::regular::read(&file, 256 * 1024)
        .map_err(|why| refuse(format!("cannot read smoke list `{}`: {why:?}", smoke.value)))?
        .ok_or_else(|| refuse(format!("smoke list `{}` is missing", smoke.value)))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| refuse(format!("smoke list `{}` must be UTF-8", smoke.value)))?;
    let cases =
        cases(text).map_err(|why| refuse(format!("smoke list `{}`: {why}", smoke.value)))?;
    Ok((file, cases))
}

fn cases(text: &str) -> std::result::Result<Vec<String>, String> {
    let mut rows = BTreeSet::new();
    for (line, id) in text.lines().enumerate() {
        let (binary, name) = id.split_once(' ').unwrap_or_default();
        if binary.is_empty()
            || binary.chars().any(char::is_whitespace)
            || name.is_empty()
            || name.trim() != name
            || id.chars().any(char::is_control)
        {
            return Err(format!(
                "line {} must contain one exact binary and case ID",
                line + 1
            ));
        }
        if !rows.insert(id.to_owned()) {
            return Err(format!("line {} repeats a case ID", line + 1));
        }
    }
    if rows.is_empty() {
        return Err("at least one smoke case is required".into());
    }
    Ok(rows.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoke_lists_preserve_exact_case_ids_from_any_binary() {
        assert_eq!(
            cases("service::database retry::one\nother::bin/tool name with spaces\n").unwrap(),
            [
                "other::bin/tool name with spaces",
                "service::database retry::one"
            ]
        );
    }

    #[test]
    fn invalid_and_duplicate_smoke_ids_are_refused() {
        for text in ["", "binary", "binary  case", "binary case\nbinary case\n"] {
            assert!(cases(text).is_err(), "{text:?}");
        }
    }
}
