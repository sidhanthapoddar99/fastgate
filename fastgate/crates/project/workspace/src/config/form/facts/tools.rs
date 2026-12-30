//! Which tools the code uses: one with settings of its own in the project, or among its packages.

use super::Facts;
use crate::config::keys::target::Runner;
use crate::init::tree::{join, name, upward};
use serde_json::Value as Json;
use toml::Value;

/// One tool that a language can use, and what shows that a project uses it.
struct Mark {
    runner: Runner,
    /// The package that brings it.
    package: &'static str,
    /// Settings files of its own.
    files: &'static [&'static str],
    /// Its table under `[tool]` in `pyproject.toml`.
    table: Option<&'static str>,
}

const fn web(runner: Runner, package: &'static str, files: &'static [&'static str]) -> Mark {
    Mark {
        runner,
        package,
        files,
        table: None,
    }
}

const fn python(runner: Runner, name: &'static str, files: &'static [&'static str]) -> Mark {
    Mark {
        runner,
        package: name,
        files,
        table: Some(name),
    }
}

/// Every tool that a project can have or not have, the usual one of its kind first.
const MARKS: &[Mark] = &[
    web(
        Runner::Oxlint,
        "oxlint",
        &[".oxlintrc.json", ".oxlintrc.jsonc", "oxlint.config.ts"],
    ),
    web(
        Runner::Oxfmt,
        "oxfmt",
        &[".oxfmtrc.json", ".oxfmtrc.jsonc", "oxfmt.config.ts"],
    ),
    web(Runner::Tsc, "typescript", &[super::TSCONFIG]),
    web(Runner::BunCheck, "@typescript/native", &[]),
    web(
        Runner::Vitest,
        "vitest",
        &[
            "vitest.config.ts",
            "vitest.config.mts",
            "vitest.config.js",
            "vitest.config.mjs",
        ],
    ),
    web(
        Runner::Jest,
        "jest",
        &[
            "jest.config.js",
            "jest.config.ts",
            "jest.config.mjs",
            "jest.config.cjs",
            "jest.config.json",
        ],
    ),
    web(
        Runner::Bun,
        "@types/bun",
        &["bun.lock", "bun.lockb", "bunfig.toml"],
    ),
    python(Runner::Ruff, "ruff", &["ruff.toml", ".ruff.toml"]),
    python(Runner::Mypy, "mypy", &["mypy.ini", ".mypy.ini"]),
    python(Runner::Ty, "ty", &["ty.toml"]),
    python(Runner::Pytest, "pytest", &["pytest.ini", "conftest.py"]),
];

/// The package that brings the tool of `runner`, for one that a project can have or not have.
pub(crate) fn package(runner: Runner) -> Option<&'static str> {
    let mark = MARKS.iter().find(|mark| mark.runner == runner);
    mark.map(|mark| mark.package)
}

/// Tools that take their inputs from a project file instead of file arguments.
pub(crate) const fn project_name(runner: Runner) -> Option<&'static str> {
    match runner {
        Runner::Tsc | Runner::BunCheck => Some(super::TSCONFIG),
        _ => None,
    }
}

/// How a project shows that it uses a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Brings {
    /// It has settings for the tool, or the tool stands among its packages.
    Yes,
    No,
}

impl Facts<'_> {
    /// A check that selects its own files needs a project at the root or above.
    /// No project file is needed for a tool that takes operands.
    pub(crate) fn check_project(
        &self,
        runner: Runner,
        root: &str,
    ) -> Result<Option<String>, &'static str> {
        let Some(name) = project_name(runner) else {
            return Ok(None);
        };
        let mut places = upward(root).map(|folder| join(folder, name));
        places.find(|file| self.is_file(file)).map(Some).ok_or(name)
    }

    /// Whether the code in `root` uses the tool of `runner`, by what stands there and above it.
    pub(crate) fn brings(&self, root: &str, runner: Runner) -> Brings {
        let Some(mark) = MARKS.iter().find(|mark| mark.runner == runner) else {
            return Brings::Yes;
        };
        let mut folders = upward(root);
        match folders.any(|folder| self.shows(folder, mark)) {
            true => Brings::Yes,
            false => Brings::No,
        }
    }

    fn shows(&self, folder: &str, mark: &Mark) -> bool {
        if mark
            .files
            .iter()
            .any(|file| self.is_file(&join(folder, file)))
        {
            return true;
        }
        match mark.table {
            Some(table) => self.python_has(folder, mark.package, table),
            None => self.web_has(folder, mark.package),
        }
    }

    /// Whether the package asks this runner to discover all tests on its own.
    pub(crate) fn calls(&self, root: &str, runner: Runner) -> bool {
        if !matches!(runner, Runner::Vitest | Runner::Bun | Runner::Jest) {
            return false;
        }
        let Some(package) = self.json(&join(root, "package.json")) else {
            return false;
        };
        let scripts = &package["scripts"];
        !scripts["pretest"].is_string()
            && !scripts["posttest"].is_string()
            && scripts["test"].as_str().and_then(crate::init::plain_runner) == Some(runner)
    }

    fn web_has(&self, folder: &str, package: &str) -> bool {
        let Some(manifest) = self.json(&join(folder, "package.json")) else {
            return false;
        };
        let lists = ["dependencies", "devDependencies", "optionalDependencies"];
        let has = |list: &str| manifest.get(list).and_then(Json::as_object);
        lists
            .iter()
            .any(|list| has(list).is_some_and(|names| names.contains_key(package)))
    }

    fn python_has(&self, folder: &str, package: &str, table: &str) -> bool {
        let Some(manifest) = self.toml(&join(folder, "pyproject.toml")) else {
            return false;
        };
        let tool = manifest.get("tool").and_then(|tool| tool.get(table));
        tool.is_some() || manifest.values().any(|value| requires(value, package))
    }

    /// Where the tool's program is in the project's own packages, seen from `root`: in the folder
    /// itself or one above it.
    pub(crate) fn program(&self, root: &str, name: &str) -> Option<String> {
        let mut up = String::new();
        for folder in upward(root) {
            for shelf in ["node_modules/.bin", ".venv/bin"] {
                let path = join(shelf, name);
                if self.is_file(&join(folder, &path)) {
                    return Some(format!("{up}{path}"));
                }
            }
            up.push_str("../");
        }
        None
    }
}

/// Whether a list of requirements anywhere in `value` names the package.
fn requires(value: &Value, package: &str) -> bool {
    match value {
        Value::Array(items) => items.iter().any(|item| match item {
            Value::String(text) => {
                let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c)));
                text[..end.unwrap_or(text.len())].eq_ignore_ascii_case(package)
            }
            other => requires(other, package),
        }),
        Value::Table(table) => table.iter().any(|(key, value)| match key.as_str() {
            "dependencies" | "dev-dependencies" if value.is_table() => value.get(package).is_some(),
            _ => requires(value, package),
        }),
        _ => false,
    }
}

/// Whether the name is one that the test tool takes for a test without any settings.
pub(crate) fn is_test(runner: Runner, path: &str) -> bool {
    let Some((stem, end)) = name(path).rsplit_once('.') else {
        return false;
    };
    if runner == Runner::Pytest {
        return end == "py" && (stem.starts_with("test_") || stem.ends_with("_test"));
    }
    let script = matches!(
        end,
        "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs"
    );
    let marked = [".test", ".spec"].iter().any(|mark| stem.ends_with(mark));
    let bun = runner == Runner::Bun && ["_test", "_spec"].iter().any(|mark| stem.ends_with(mark));
    let jest = runner == Runner::Jest && path.split('/').any(|part| part == "__tests__");
    script && (marked || bun || jest)
}
