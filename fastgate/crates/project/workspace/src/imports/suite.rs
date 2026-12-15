//! A whole suite's additional inputs under a declared reads promise. Unlike ordering,
//! reuse gets no later report of modules loaded by library code. Check that code too.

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

    /// None means the normal whole-checkout key. A build output has no source to scan.
    pub fn inputs(self, sources: &Sources<'_>) -> Option<BTreeSet<String>> {
        if sources.tests.is_empty() || !sources.links.is_empty() {
            return None;
        }
        let mut files = BTreeSet::new();
        let mut names = BTreeSet::new();
        for (path, bytes) in &sources.files {
            if self.custom(path) {
                return None;
            }
            if self.reads(path) {
                let text = std::str::from_utf8((*bytes)?).ok()?;
                if !self.plain(path, text) {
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
        files.extend(named.cloned());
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
        match self {
            Self::Python => {
                matches!(
                    name,
                    "conftest.py"
                        | "sitecustomize.py"
                        | "usercustomize.py"
                        | "pytest.toml"
                        | ".pytest.toml"
                        | ".pytest.ini"
                        | "pytest.ini"
                        | "setup.cfg"
                        | "tox.ini"
                ) || name.ends_with(".pth")
                    || name.starts_with("test") && name.ends_with(".txt")
            }
            Self::Web => {
                js::is_config(&lower) && name != "package.json"
                    || name.starts_with("setup")
                    || name.starts_with("preload")
                    || name.contains(".setup.")
                    || name.starts_with(".babelrc")
                    || name.starts_with("tsconfig")
                    || name.starts_with("jsconfig")
            }
        }
    }

    fn plain(self, path: &str, text: &str) -> bool {
        match self {
            Self::Python if !self.code(path) => {
                !contains(text, &["pytest", "addopts", "plugin", "entry-point", "\\"])
            }
            Self::Python => plain_python(text),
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
            Self::Web => plain_web(text),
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

// Check even comments and library code. A false alarm costs only a fresh run.
#[rustfmt::skip]
const PYTHON_DYNAMIC: &[&str] = &[
    "importlib", "__import__", "import_module", "importorskip", "plugin", "open", "pathlib",
    "read_", "load", "exec", "eval", "getattr", "subprocess", "runpy", "pkgutil", "pkg_resources",
    "sys.", "os.", "get_data", "listdir", "scandir", "glob", "walk", "__file__", "coding:", "coding=",
];

#[rustfmt::skip]
const WEB_DYNAMIC: &[&str] = &[
    "Bun", "child_process", "Worker", "spawn", "exec", "plugin", "eval", "Function",
    "readFile", "getBuiltinModule", "Snapshot", "URL", "import.meta", "glob", "readdir",
    "createRequire", "__dirname", "__filename", "mock", "require.resolve", "fetch(",
];

fn plain_python(text: &str) -> bool {
    // Even an aliased file API still names its module at the import site.
    let file_api = |word| {
        matches!(
            word,
            "os" | "io"
                | "sys"
                | "builtins"
                | "sqlite3"
                | "zipfile"
                | "tarfile"
                | "shutil"
                | "numpy"
                | "pandas"
                | "fileinput"
                | "ctypes"
                | "inspect"
        )
    };
    if contains(text, PYTHON_DYNAMIC) || import_words(text).any(file_api) {
        return false;
    }
    text.lines().all(|line| {
        !line.contains("import") || !line.contains(['\\', '(', '*', ';', '\x0c']) && line.is_ascii()
    })
}

fn plain_web(text: &str) -> bool {
    if contains(text, WEB_DYNAMIC) {
        return false;
    }
    text.lines().all(plain_statement)
}

fn plain_statement(line: &str) -> bool {
    let line = line.trim_start();
    let statement = line.starts_with("import") || line.starts_with("export");
    if line.contains("import")
        && (!line.starts_with("import")
            || line.matches("import").count() != 1
            || line.contains("require"))
    {
        return false;
    }
    if !statement && !line.contains("require") && !line.contains("from") {
        return true;
    }
    if !line.is_ascii() || line.contains(['\\', '`']) || line.contains("/*") {
        return false;
    }
    if line.contains("require") {
        return line.matches("require").count() == 1
            && line.split_once("require").is_some_and(|(_, after)| {
                after
                    .trim_start()
                    .strip_prefix('(')
                    .is_some_and(|arg| plain_spec(arg, true))
            });
    }
    if !line.contains("from") && line.starts_with("export") {
        return true;
    }
    let spec = line
        .split_once("from")
        .map(|(_, spec)| spec)
        .or_else(|| line.strip_prefix("import"));
    statement && spec.is_some_and(|spec| plain_spec(spec, false))
}

/// Accept only a plain module name. A loader, URL, alias, or import of data can read
/// files outside the graph of code.
fn plain_spec(text: &str, call: bool) -> bool {
    let text = text.trim_start();
    let Some(quote) = text.chars().next().filter(|c| matches!(c, '\'' | '"')) else {
        return false;
    };
    let Some((spec, rest)) = text[1..].split_once(quote) else {
        return false;
    };
    let simple = if call {
        rest.trim_start().starts_with(')')
    } else {
        matches!(rest.trim(), "" | ";")
    };
    let local = spec.starts_with("./") || spec.starts_with("../");
    simple
        && spec.len() < 300
        && (matches!(spec, "bun:test" | "vitest" | "@jest/globals")
            || local
                && !spec.contains(['?', '#', '%', ':'])
                && (!file_name(spec).contains('.') || js::is_code(spec)))
}

/// An ignored source or config could load listed files that no scanned source names.
pub fn unscanned(path: &str) -> bool {
    [Suite::Web, Suite::Python]
        .iter()
        .any(|suite| suite.reads(path) || suite.custom(path))
}
