//! The Python rules.
//!
//! - Every `import` and `from` anywhere in the text, also in a string, under `TYPE_CHECKING` or in
//!   a function. Every `__init__.py` on the way, and every `conftest.py` above a test. A file
//!   behind a link has two places, and the rules hold for both.
//! - A dotted text that names a module of the project, such as `mock.patch("a.b.c")`.
//! - In test code, a text that names a folder or a file leads to the Python files in it.
//! - In test code, an import of a computed name and a walk through folders reach everything. In
//!   the project's own code they do not: the modules that were loaded are compared after the run.

use super::graph::{Graph, Reach, Why, follow};
use super::{Paths, Sources, file_name, folder, lines, quoted, starts_word};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use text::wide;

mod found;
mod names;
mod text;

pub use found::is_found;

/// The files that pytest takes its settings from in a folder, the first found first.
pub const CONFIGS: [&str; 7] = [
    "pytest.toml",
    ".pytest.toml",
    "pytest.ini",
    ".pytest.ini",
    "pyproject.toml",
    "tox.ini",
    "setup.cfg",
];

/// The files that say which released packages a script gets, by their names.
pub const PACKAGES: [&str; 6] = [
    "pyproject.toml",
    "uv.lock",
    "poetry.lock",
    "requirements.txt",
    "setup.cfg",
    ".python-version",
];

const TEST_FOLDERS: [&str; 2] = ["test", "tests"];

/// Whether the scan needs the bytes of this file.
pub fn reads(path: &str) -> bool {
    is_code(path) || is_config(path)
}

pub(super) fn is_code(path: &str) -> bool {
    path.ends_with(".py")
}

fn is_config(path: &str) -> bool {
    ["pyproject.toml", "setup.cfg", "pytest.ini", "tox.ini"].contains(&file_name(path))
}

/// Whether the code imports a name that it computes. [`scan`] asks that only of code that tests
/// alone load, because a test tool tells what the rest loaded. Nothing tells it of a script.
pub fn computes(text: &str) -> bool {
    let code = |line: &&str| !line.trim_start().starts_with('#');
    text.lines().filter(code).any(text::computed)
}

pub fn scan(sources: &Sources<'_>) -> Reach {
    let paths = Paths::new(sources);
    let mut scan = Scan {
        side: super::test_side(sources, &TEST_FOLDERS),
        graph: Graph::new(paths.names.len()),
        programs: BTreeMap::new(),
        named: HashMap::new(),
        paths,
    };
    let mut always = sources.always.clone();
    for path in sources.files.keys().filter(|path| is_config(path)) {
        if let Some(bytes) = sources.bytes(path) {
            scan.config(&String::from_utf8_lossy(&bytes), &mut always);
        }
    }
    let starts = sources.tests.iter().chain(&always);
    let starts = starts.filter_map(|path| scan.paths.at(path)).collect();
    follow(starts, |at| {
        scan.look(sources, at);
        scan.graph.after(at)
    });
    let code = scan.paths.names.iter().map(|path| is_code(path)).collect();
    Reach::new(&always, &sources.tests, scan.paths, scan.graph, code)
}

struct Scan {
    paths: Paths,
    graph: Graph,
    /// The files that only tests load.
    side: BTreeSet<String>,
    /// The project's installed commands and plugins, by name, with the module each starts.
    programs: BTreeMap<String, String>,
    /// The node for each path's end that some text named.
    named: HashMap<String, Option<usize>>,
}

impl Scan {
    /// Adds the edges of one node: what a file names, and each `conftest.py` above a test.
    fn look(&mut self, sources: &Sources<'_>, at: usize) {
        let Some(path) = self.paths.names.get(at).cloned() else {
            return;
        };
        let test = sources.tests.contains(&path);
        if is_code(&path) {
            match sources.bytes(&path) {
                Some(bytes) => self.file(at, &String::from_utf8_lossy(&bytes), test),
                None => self.graph.widen(at, 0, "the file was not read"),
            }
        }
        if test {
            self.conftests(&path);
        }
    }

    /// Entry points (`name = "a.b:c"`) and plugins (`-p a.b`) from a config's text.
    fn config(&mut self, text: &str, always: &mut BTreeSet<String>) {
        let (mut entries, mut plugins) = (false, false);
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                entries = ["scripts", "entry", "plugins"]
                    .iter()
                    .any(|word| line.contains(word));
                plugins = line.contains("pytest11");
            } else if let Some((name, value)) = line.split_once('=').filter(|_| entries) {
                let name = name.trim().trim_matches(['"', '\'']);
                let module = value.trim().trim_matches(['"', '\'', ',']);
                if module.is_empty() {
                    plugins = name == "pytest11";
                } else if plugins {
                    self.always(module, always);
                }
                self.programs.insert(name.to_owned(), module.to_owned());
            }
            let mut words = line
                .split([' ', '"', '\'', ','])
                .skip_while(|word| *word != "-p");
            if let Some(plugin) = words.nth(1) {
                self.always(plugin, always);
            }
        }
    }

    fn always(&self, module: &str, always: &mut BTreeSet<String>) {
        always.extend(
            self.modules(module)
                .into_iter()
                .map(|at| self.paths.names[at].clone()),
        );
    }

    fn file(&mut self, at: usize, text: &str, test: bool) {
        let aliases = self.paths.aliases(at);
        for alias in &aliases {
            self.packages(at, folder(alias));
        }
        let side = self.side.contains(&self.paths.names[at]);
        let mut named = false;
        let mut before = "";
        for (number, start, line) in lines(text) {
            // `import` is a keyword, so each one is a statement or stands in a text.
            for (found, _) in line
                .match_indices("import")
                .filter(|(at, _)| starts_word(line, *at))
            {
                let head = if line[..found].trim().is_empty() {
                    before
                } else {
                    &line[..found]
                };
                let after = &text[start + found + "import".len()..];
                self.statement(at, (head, after), number, &aliases, side);
            }
            before = line.strip_suffix('\\').unwrap_or_default();
            if line.trim_start().starts_with('#') {
                continue;
            }
            named |= self.texts(at, (number, line), &aliases, side);
            if side && let Some(why) = wide(line) {
                self.graph.widen(at, number, why);
            }
        }
        if test && !named && text.contains("__file__") {
            self.graph
                .widen(at, 0, "it uses its own path and names no file");
        }
    }

    /// Every text of one line. Returns whether test code names a file or a folder in one.
    fn texts(
        &mut self,
        at: usize,
        (number, line): (usize, &str),
        aliases: &[String],
        side: bool,
    ) -> bool {
        let mut named = false;
        for (_, whole) in quoted(line, "'\"") {
            // In front of a computed part only the whole words of a name are known.
            for (cut, _) in whole.match_indices(['{', '%']) {
                let known = whole[..cut].rfind('.').map_or("", |dot| &whole[..=dot]);
                self.module_text(at, known, number, aliases);
            }
            for part in whole.split(['{', '}']).filter(|part| part.len() < 300) {
                self.module_text(at, part, number, aliases);
                named |= side && self.path_text(at, part, number);
            }
        }
        named
    }
}

/// Whether a path is named as pytest names a test file by default, before any run has said which
/// files are tests.
pub fn is_test_file(path: &str) -> bool {
    let name = file_name(path);
    name.starts_with("test_") && name.ends_with(".py") || name.ends_with("_test.py")
}
