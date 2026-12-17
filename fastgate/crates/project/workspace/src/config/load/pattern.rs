//! One line of `.fastgate/.fastignore`, turned into the project globs an ignore list holds. A line
//! means what it means in a `.gitignore` at the project root:
//!
//! - a line that ends with `/` names a folder: everything below it;
//! - a line with no `/` other than a trailing one matches that name at any depth;
//! - any other line, with or without a leading `/`, is anchored at the project root;
//! - a line that names a file or a folder also matches everything below it;
//! - `!` at the start takes back what the lines before it matched, and a later line may match it
//!   again;
//! - `*`, `?`, `[...]` and `**` mean what they mean in Git: `*` stays inside one name;
//! - a backslash takes the next character as it is, and spaces at the end do not count.
//!
//! Unlike Git, a `!` line can take back a file inside a folder that an earlier line names, because
//! fastgate looks at each file's own path.

/// The globs of one line: the name itself and everything below it, each with a leading `!` when the
/// line takes paths back. `None` for a blank line and a comment.
pub(in crate::config) fn globs(line: &str) -> Result<Option<Vec<String>>, String> {
    let line = trimmed(line);
    if line.is_empty() || line.starts_with('#') {
        return Ok(None);
    }
    let (negated, body) = match line.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let (folder, name) = match body.strip_suffix('/') {
        Some(name) => (true, name),
        None => (false, body),
    };
    let anchored = name.contains('/') || name == "**";
    let name = literal(name.strip_prefix('/').unwrap_or(name))?;
    if name.is_empty() || name.ends_with('/') {
        return Err("the line names no file or folder".into());
    }
    if anchored && name.starts_with('!') {
        return Err("a name at the root that starts with `!` cannot be listed".into());
    }
    let base = if anchored { name } else { format!("**/{name}") };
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
    Ok(Some(
        out.into_iter()
            .map(|glob| format!("{sign}{glob}"))
            .collect(),
    ))
}

/// The line without the spaces at its end, unless a backslash keeps the last one.
fn trimmed(line: &str) -> &str {
    let cut = line.trim_end_matches([' ', '\t', '\r']);
    let kept = cut.len() - cut.trim_end_matches('\\').len();
    if kept % 2 == 1 && cut.len() < line.len() {
        &line[..=cut.len()]
    } else {
        cut
    }
}

/// The name as fastgate's globs write it: a brace is plain in Git's patterns, and a backslash makes
/// the next character plain, so each such character stands in a class of its own.
fn literal(name: &str) -> Result<String, String> {
    let mut out = String::with_capacity(name.len());
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        let c = match c {
            '\\' => match chars.next() {
                None => return Err("a backslash at the end takes no character".into()),
                Some('\\') => return Err("a name with a backslash in it cannot be listed".into()),
                Some(next) => next,
            },
            '{' | '}' => c,
            _ => {
                out.push(c);
                continue;
            }
        };
        match c {
            '{' | '}' | '*' | '?' | '[' | ']' => out.extend(['[', c, ']']),
            _ => out.push(c),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::globs;

    fn of(line: &str) -> Vec<String> {
        let globs = globs(line).unwrap_or_else(|why| panic!("{line}: {why}"));
        globs.unwrap_or_default()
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
    fn a_bang_takes_paths_back() {
        assert_eq!(of("!a/b.json"), ["!a/b.json", "!a/b.json/**"]);
    }

    #[test]
    fn blank_lines_and_comments_name_nothing() {
        for line in ["", "   ", "# a note", "\r"] {
            assert!(of(line).is_empty(), "{line:?}");
        }
    }

    #[test]
    fn a_backslash_or_a_brace_is_plain_text() {
        assert_eq!(of("\\#notes"), ["**/#notes", "**/#notes/**"]);
        assert_eq!(of("\\!x/"), ["**/!x/**"]);
        assert_eq!(of("/a/{b,c}/"), ["a/[{]b,c[}]/**"]);
        assert_eq!(of("/a\\*b/"), ["a[*]b/**"]);
        assert_eq!(of("/a b/  "), ["a b/**"]);
        assert_eq!(of("/a\\ "), ["a ", "a /**"]);
    }

    #[test]
    fn a_line_that_cannot_be_kept_exactly_is_refused() {
        for line in ["/", "!/", "a//", "/\\!x", "a\\\\b", "a\\"] {
            assert!(globs(line).is_err(), "{line}");
        }
    }
}
