//! The languages whose tests fast-gate reads, which files hold their tests, and their grammars.

use tree_sitter::{Language, Parser, Tree};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    Rust,
    Python,
    TypeScript,
    /// TypeScript with JSX, which needs its own grammar.
    Tsx,
    JavaScript,
}

impl Lang {
    /// The language of a file, by its extension, or `None` for a file fast-gate does not read.
    pub fn of(path: &str) -> Option<Self> {
        let ext = path.rsplit_once('.')?.1;
        Some(match ext {
            "rs" => Self::Rust,
            "py" => Self::Python,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "js" | "mjs" | "cjs" | "jsx" => Self::JavaScript,
            _ => return None,
        })
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::JavaScript => "javascript",
        }
    }

    fn grammar(self) -> Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
        }
    }

    /// The file's syntax tree, or why there is none. A tree with syntax errors is still returned:
    /// tree-sitter recovers, and the caller decides what an error inside a test means.
    /// JavaScript or TypeScript, with JSX or not.
    pub const fn is_js(self) -> bool {
        matches!(self, Self::TypeScript | Self::Tsx | Self::JavaScript)
    }

    pub fn parse(self, text: &str) -> Result<Tree, String> {
        let mut parser = Parser::new();
        parser
            .set_language(&self.grammar())
            .map_err(|e| format!("the {} grammar does not load: {e}", self.name()))?;
        parser
            .parse(text, None)
            .ok_or_else(|| format!("the {} parser gave no tree", self.name()))
    }

    /// Whether a file of this language may hold tests, as each runner finds them by default:
    /// any Rust file, since `#[test]` may sit in any module; pytest's `test_*.py` and `*_test.py`;
    /// bun's and vitest's `*.test.*`, `*_test.*`, `*.spec.*` and `*_spec.*`.
    pub fn may_hold_tests(self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
        match self {
            Self::Rust => true,
            Self::Python => stem.starts_with("test_") || stem.ends_with("_test"),
            Self::TypeScript | Self::Tsx | Self::JavaScript => [".test", "_test", ".spec", "_spec"]
                .iter()
                .any(|m| stem.ends_with(m)),
        }
    }

    /// Whether the whole file is test code: a Rust file in a `tests` folder or named `tests.rs`
    /// or `*_tests.rs`; every Python, TypeScript and JavaScript test file; and a Python,
    /// TypeScript or JavaScript helper in a `tests`, `test` or `__tests__` folder, or a pytest
    /// `conftest.py`. A Rust source file with a `#[cfg(test)]` module is test code in that module
    /// alone. A helper with no test in it is read for waits and shared state, never measured as a
    /// test file.
    pub fn whole_file_is_tests(self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        let in_folder = |folders: &[&str]| {
            folders
                .iter()
                .any(|f| path.starts_with(&format!("{f}/")) || path.contains(&format!("/{f}/")))
        };
        match self {
            Self::Rust => {
                in_folder(&["tests"]) || name == "tests.rs" || name.ends_with("_tests.rs")
            }
            _ => {
                self.may_hold_tests(path)
                    || in_folder(&["tests", "test", "__tests__"])
                    || name == "conftest.py"
            }
        }
    }

    /// Whether the file is read at all: it may hold tests, or it is test code whole.
    pub fn is_test_code(self, path: &str) -> bool {
        self.may_hold_tests(path) || self.whole_file_is_tests(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_runner_finds_its_test_files_by_name() {
        assert_eq!(Lang::of("a/b.test.tsx"), Some(Lang::Tsx));
        assert_eq!(Lang::of("README.md"), None);
        assert!(Lang::Python.may_hold_tests("app/tests/test_api.py"));
        assert!(Lang::Python.may_hold_tests("api_test.py"));
        assert!(!Lang::Python.may_hold_tests("app/conftest.py"));
        assert!(Lang::TypeScript.may_hold_tests("src/a.spec.ts"));
        assert!(!Lang::TypeScript.may_hold_tests("src/testing.ts"));
        assert!(Lang::Rust.may_hold_tests("src/lib.rs"));
        assert!(Lang::Rust.whole_file_is_tests("crates/x/tests/run.rs"));
        assert!(!Lang::Rust.whole_file_is_tests("crates/x/src/run.rs"));
    }

    #[test]
    fn every_grammar_loads_and_parses() {
        for (lang, text) in [
            (Lang::Rust, "fn a() {}"),
            (Lang::Python, "def a(): pass"),
            (Lang::TypeScript, "const a: number = 1;"),
            (Lang::Tsx, "const a = <b />;"),
            (Lang::JavaScript, "const a = 1;"),
        ] {
            let tree = lang.parse(text).expect("a tree");
            assert!(!tree.root_node().has_error(), "{}", lang.name());
        }
    }
}
