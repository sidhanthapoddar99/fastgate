//! Exact file and folder operands for Bun, Vitest and Jest so none of the three runs a copy in
//! another folder or a sibling whose name starts with the chosen path.

use super::Start;
use std::path::Path;

/// Prefixes relative paths with `./` so `bun test` matches only that file or folder, rather than
/// every path in the project containing those characters as a substring.
pub(super) fn bun(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .map(|path| {
            if Path::new(path).is_absolute()
                || path.starts_with("./")
                || path.starts_with("../")
                || path.starts_with(".\\")
                || path.starts_with("..\\")
            {
                path.clone()
            } else {
                format!("./{path}")
            }
        })
        .collect()
}

/// Canonical files and trailing-slash folders for Vitest's exact sequencer filter.
pub(super) fn vitest_json(cwd: &Path, selected: &[String]) -> String {
    let (files, dirs) = resolved_sets(cwd, selected);
    serde_json::json!({ "files": files, "dirs": dirs }).to_string()
}

fn resolved_sets(cwd: &Path, selected: &[String]) -> (Vec<String>, Vec<String>) {
    let base = fastgate_base::path::canonical(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    for entry in selected {
        let full = base.join(entry);
        let real = fastgate_base::path::canonical(&full).unwrap_or(full);
        let text = real.to_string_lossy().replace('\\', "/");
        if real.is_dir() {
            let dir = if text.ends_with('/') {
                text
            } else {
                format!("{text}/")
            };
            dirs.push(dir);
        } else {
            files.push(text);
        }
    }
    (files, dirs)
}

/// Exact file/folder operands for Jest. When every entry is a file, `--runTestsByPath` matches
/// literal paths without regex parsing. When any entry is a folder, anchored regexes match only
/// files inside that exact folder or equal to that exact file.
pub(super) fn jest(start: &Start<'_>, selected: &[String], ours: &mut Vec<String>) -> Vec<String> {
    if selected.is_empty() {
        return Vec::new();
    }
    let any_dir = selected.iter().any(|path| start.cwd.join(path).is_dir());
    if !any_dir {
        if !start.suite.args.iter().any(|arg| arg == "--runTestsByPath") {
            ours.push("--runTestsByPath".to_owned());
        }
        return selected.to_vec();
    }
    let base =
        fastgate_base::path::canonical(start.cwd).unwrap_or_else(|_| start.cwd.to_path_buf());
    selected
        .iter()
        .map(|entry| jest_anchored_pattern(&base, entry))
        .collect()
}

fn jest_anchored_pattern(base: &Path, entry: &str) -> String {
    let full = base.join(entry);
    let real = fastgate_base::path::canonical(&full).unwrap_or(full);
    let text = real.to_string_lossy();
    let trimmed = text.trim_end_matches(['/', '\\']);
    let mut escaped = String::with_capacity(trimmed.len() + 8);
    escaped.push('^');
    for ch in trimmed.chars() {
        if matches!(ch, '/' | '\\') {
            escaped.push_str(if cfg!(windows) { "[/\\\\]" } else { "/" });
        } else {
            if "\\^$.*+?()[]{}|".contains(ch) {
                escaped.push('\\');
            }
            escaped.push(ch);
        }
    }
    if real.is_dir() {
        escaped.push_str(if cfg!(windows) { "[/\\\\]" } else { "/" });
    } else {
        escaped.push('$');
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn exact_paths_anchor_files_and_folders_without_substring_leaks() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("a")).unwrap();
        fs::write(dir.path().join("a/x+1.test.js"), "").unwrap();

        let bun = bun(&[
            "a/x+1.test.js".into(),
            "./a/x.test.js".into(),
            "/abs/x.test.js".into(),
        ]);
        assert_eq!(bun, ["./a/x+1.test.js", "./a/x.test.js", "/abs/x.test.js"]);

        let (files, dirs) = resolved_sets(dir.path(), &["a/x+1.test.js".into(), "a".into()]);
        assert_eq!(files.len(), 1);
        assert!(files[0].ends_with("/a/x+1.test.js"));
        assert_eq!(dirs.len(), 1);
        assert!(dirs[0].ends_with("/a/"));

        let base = fastgate_base::path::canonical(dir.path()).unwrap();
        let file_pat = jest_anchored_pattern(&base, "a/x+1.test.js");
        assert!(file_pat.starts_with('^') && file_pat.ends_with("/a/x\\+1\\.test\\.js$"));
        let dir_pat = jest_anchored_pattern(&base, "a");
        assert!(dir_pat.starts_with('^') && dir_pat.ends_with("/a/"));
    }
}
