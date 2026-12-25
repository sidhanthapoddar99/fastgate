//! A whole suite's additional inputs under a declared reads promise. Unlike ordering,
//! reuse gets no later report of modules loaded by library code. Check that code too.

mod plain;

use super::{Sources, file_name, js, python};
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub enum Suite {
    Python,
    Web,
}

impl Suite {
    pub fn reads(self, path: &str) -> bool {
        match self {
            Self::Python => python::reads(path),
            Self::Web => js::reads(path),
        }
    }

    /// Take every possible default test, even those outside the target's own folder.
    pub fn test(self, path: &str) -> bool {
        match self {
            Self::Python => python::is_test_file(&path.to_ascii_lowercase()),
            Self::Web => js::is_test_file(path) || js::test_variant(&path.to_ascii_lowercase()),
        }
    }

    /// Whether [`Suite::inputs`] can give an answer for files with these names. A file that may
    /// change what a test loads, such as a config of the tool, leaves none whatever its text is, so
    /// nobody has to read a file to know that.
    pub fn may_scan<'p>(self, mut paths: impl Iterator<Item = &'p String>) -> bool {
        !paths.any(|path| self.custom(path))
    }

    /// None means the normal whole-checkout key. A build output has no source to scan.
    pub fn inputs(self, sources: &Sources<'_>) -> Option<BTreeSet<String>> {
        if sources.tests.is_empty()
            || !sources.links.is_empty()
            || !self.may_scan(sources.files.keys())
        {
            return None;
        }
        let mut files = BTreeSet::new();
        let mut names = BTreeSet::new();
        for (path, bytes) in &sources.files {
            if self.reads(path) {
                let text = std::str::from_utf8((*bytes)?).ok()?;
                if !self.plain(sources, path, text) {
                    return None;
                }
                if self.code(path) {
                    names.extend(import_words(text).map(str::to_ascii_lowercase));
                } else {
                    files.insert(path.clone());
                }
            }
        }
        let reach = match self {
            Self::Web => js::scan(sources, false),
            Self::Python => python::scan(sources),
        };
        for test in &sources.tests {
            if reach.wide(test).is_some() || !reach.built(test).is_empty() {
                return None;
            }
            files.extend(reach.files(test).map(str::to_owned));
        }
        // A basename can mean several modules (a different Python search root, a
        // TypeScript source beside emitted JS, or a directory index). Cover them all,
        // including those a graph built for ordering did not choose.
        let named = sources.files.keys().filter(|path| possible(path, &names));
        for path in named {
            // A require can execute a file without a suffix. The scan has no bytes for it.
            if matches!(self, Self::Web) && !file_name(path).contains('.') {
                return None;
            }
            files.insert(path.clone());
        }
        Some(files)
    }

    fn code(self, path: &str) -> bool {
        match self {
            Self::Python => python::is_code(path),
            Self::Web => js::is_code(path),
        }
    }

    fn custom(self, path: &str) -> bool {
        let lower = path.to_ascii_lowercase();
        let name = file_name(&lower);
        if self.reads(&lower) && !self.reads(path) {
            return true;
        }
        if self.parent_config(name) && !matches!(name, "package.json" | "pyproject.toml") {
            return true;
        }
        match self {
            Self::Python => {
                matches!(name, "setup.py" | "sitecustomize.py" | "usercustomize.py")
                    || name.ends_with(".pth")
                    || name.starts_with("test") && name.ends_with(".txt")
            }
            Self::Web => {
                name.starts_with("setup") || name.starts_with("preload") || name.contains(".setup.")
            }
        }
    }

    /// Files discovered by walking up from the checkout. An ancestor manifest has
    /// no scanned bytes, so even one with ordinary settings vetoes narrowing.
    pub fn parent_config(self, name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        let name = lower.as_str();
        match self {
            Self::Python => name == "conftest.py" || python::CONFIGS.contains(&name),
            Self::Web => {
                js::is_config(name)
                    || name.starts_with(".babelrc")
                    || name.starts_with("tsconfig")
                    || name.starts_with("jsconfig")
            }
        }
    }

    fn plain(self, sources: &Sources<'_>, path: &str, text: &str) -> bool {
        match self {
            Self::Python if !self.code(path) => {
                !contains(text, &["pytest", "addopts", "plugin", "entry-point", "\\"])
            }
            Self::Python => plain::python(sources, path, text),
            Self::Web if file_name(path) == "package.json" => {
                let Ok(serde_json::Value::Object(map)) = serde_json::from_str(text) else {
                    return false;
                };
                ![
                    "jest",
                    "babel",
                    "imports",
                    "exports",
                    "browser",
                    "main",
                    "module",
                    "workspaces",
                ]
                .iter()
                .any(|key| map.contains_key(*key))
            }
            Self::Web if !self.code(path) => false,
            Self::Web => plain::web(text),
        }
    }
}

fn separator(c: char) -> bool {
    !c.is_ascii_alphanumeric() && c != '_'
}

fn import_words(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| contains(line, &["import", "from", "require"]))
        .flat_map(|line| line.split(separator))
        .filter(|word| !word.is_empty())
}

fn possible(path: &str, names: &BTreeSet<String>) -> bool {
    if fastgate_base::forbidden(std::path::Path::new(path)) {
        return false;
    }
    let name = file_name(path);
    let first = name.split(separator).next().unwrap_or("");
    let first = first.to_ascii_lowercase();
    matches!(first.as_str(), "" | "index" | "__init__") || names.contains(&first)
}

fn contains(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

/// An ignored source or config could load listed files that no scanned source names.
pub fn unscanned(path: &str) -> bool {
    [Suite::Web, Suite::Python]
        .iter()
        .any(|suite| suite.reads(path) || suite.custom(path))
}
