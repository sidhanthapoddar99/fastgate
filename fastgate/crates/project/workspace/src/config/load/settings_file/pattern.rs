//! One `.gitignore`-style line of a list section, turned into the project globs a boundary list
//! holds. Every line counts from the project root, not from the file's folder:
//!
//! - a line that ends with `/` names a folder: everything below it;
//! - a line with no `/` other than a trailing one matches that name at any depth;
//! - any other line, with or without a leading `/`, is anchored at the project root;
//! - a line that names a file or a folder also matches everything below it, as Git's does;
//! - `!` at the start takes back what the lines before it matched;
//! - `*`, `?`, `[...]` and `**` mean what they mean in Git: `*` stays inside one name.
//!
//! A line whose Git meaning the glob engine cannot keep exactly is refused, never matched some
//! other way: braces, backslash escapes other than a leading `\#`, and a name starting with `!`.

/// The globs of one pattern line: the name itself and everything below it, each with a leading
/// `!` when the line takes paths back.
pub(super) fn globs(line: &str) -> Result<Vec<String>, String> {
    let (negated, body) = match line.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (
            false,
            line.strip_prefix('\\')
                .filter(|rest| rest.starts_with('#'))
                .unwrap_or(line),
        ),
    };
    if body.starts_with('!') || line.starts_with("\\!") {
        return Err("a name that starts with `!` cannot be listed".into());
    }
    if body.contains(['{', '}']) {
        return Err("braces are literal in Git's patterns; write one line per name".into());
    }
    if body.contains('\\') {
        return Err("a backslash escape is not taken; only a leading `\\#` is".into());
    }
    let (folder, name) = match body.strip_suffix('/') {
        Some(name) => (true, name),
        None => (false, body),
    };
    let anchored = name.contains('/') || name == "**";
    let name = name.strip_prefix('/').unwrap_or(name);
    if name.is_empty() || name.ends_with('/') {
        return Err("the pattern names no file or folder".into());
    }
    let base = if anchored {
        name.to_owned()
    } else {
        format!("**/{name}")
    };
    let mut out = Vec::with_capacity(2);
    if base == "**" || base.ends_with("/**") {
        out.push(base);
    } else {
        if !folder {
            out.push(base.clone());
        }
        out.push(format!("{base}/**"));
    }
    let sign = if negated { "!" } else { "" };
    Ok(out
        .into_iter()
        .map(|glob| format!("{sign}{glob}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::globs;

    fn of(line: &str) -> Vec<String> {
        globs(line).unwrap_or_else(|why| panic!("{line}: {why}"))
    }

    #[test]
    fn a_name_without_a_slash_matches_at_any_depth() {
        assert_eq!(of("*.snap"), ["**/*.snap", "**/*.snap/**"]);
        assert_eq!(of("fixtures/"), ["**/fixtures/**"]);
    }

    #[test]
    fn a_slash_anchors_the_line_at_the_project_root() {
        assert_eq!(of("/README.md"), ["README.md", "README.md/**"]);
        assert_eq!(of("services/api/**"), ["services/api/**"]);
        assert_eq!(of("a/b/"), ["a/b/**"]);
        assert_eq!(of("**/x.json"), ["**/x.json", "**/x.json/**"]);
        assert_eq!(of("**"), ["**"]);
    }

    #[test]
    fn a_bang_takes_paths_back_and_an_escaped_hash_is_a_name() {
        assert_eq!(of("!a/b.json"), ["!a/b.json", "!a/b.json/**"]);
        assert_eq!(of("\\#notes"), ["**/#notes", "**/#notes/**"]);
    }

    #[test]
    fn a_line_git_reads_another_way_is_refused() {
        for line in ["{a,b}", "a\\ b", "\\!x", "!!x", "/", "!/", "a//"] {
            assert!(globs(line).is_err(), "{line}");
        }
    }
}
