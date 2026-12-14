//! Which files a line of words leads to.

use super::recipes::reached;
use super::{DEEPEST, Line, Reader, base, expand, script, split};
use fastgate_base::fs::regular;
use fastgate_cache::files::Kind;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// A script that is larger was generated, and is not followed.
const LARGEST: usize = 256 << 10;

/// The endings of files that are run and not read.
#[rustfmt::skip]
const SCRIPTS: [&str; 20] = [
    "bash", "bat", "cjs", "cmd", "cts", "fish", "js", "just", "lua", "mjs", "mk", "mts", "php",
    "pl", "ps1", "py", "rb", "sh", "ts", "zsh",
];

/// Programs that run what a file of a fixed name says, and the names of that file.
const RUNNERS: [(&str, &[&str]); 16] = [
    ("make", MAKE),
    ("gmake", MAKE),
    ("just", &["justfile", "Justfile", ".justfile"]),
    ("task", &["Taskfile.yml", "Taskfile.yaml", "taskfile.yml"]),
    ("rake", &["Rakefile"]),
    ("tox", &["tox.ini", "pyproject.toml"]),
    ("nox", &["noxfile.py"]),
    ("mise", &["mise.toml", ".mise.toml"]),
    ("deno", &["deno.json", "deno.jsonc"]),
    ("composer", &["composer.json"]),
    ("hatch", PYTHON),
    ("pdm", PYTHON),
    ("pixi", &["pixi.toml", "pyproject.toml"]),
    ("poe", PYTHON),
    ("rye", PYTHON),
    ("cmake", &["CMakePresets.json"]),
];
const MAKE: &[&str] = &["GNUmakefile", "makefile", "Makefile"];
const PYTHON: &[&str] = &["pyproject.toml"];

/// Where pytest reads options of its own.
const PYTEST: [&str; 5] = [
    ".pytest.ini",
    "pyproject.toml",
    "pytest.ini",
    "setup.cfg",
    "tox.ini",
];

/// Programs that run the scripts of a `package.json`.
const PACKAGES: [&str; 8] = [
    "bun",
    "lerna",
    "npm",
    "npm-run-all",
    "nx",
    "pnpm",
    "turbo",
    "yarn",
];
/// Words that make such a program run a script in other packages than the nearest one.
#[rustfmt::skip]
const WORKSPACE: [&str; 13] = [
    "--filter", "--recursive", "--workspace", "--workspaces", "-F", "-r", "-w", "-ws", "lerna",
    "nx", "turbo", "workspace", "workspaces",
];

impl Reader<'_> {
    pub(super) fn follow(&mut self, line: &Line) {
        let words: BTreeSet<&str> = line.words.iter().map(String::as_str).collect();
        let folders = self.folders(line, &words);
        let runs = |program: &str| words.iter().any(|word| base(word) == program);
        for folder in &folders {
            for word in &words {
                // What is left of `$ROOT/x.sh` begins with the slash.
                let path = word.trim_start_matches('/');
                if let Some(path) = joined(folder, path)
                    && self.lists(&path)
                    && self.is_script(&path)
                {
                    self.read(&path, line, |text, _| (String::new(), script(text)));
                }
            }
            for (program, names) in RUNNERS {
                for name in names.iter().filter(|_| runs(program)) {
                    self.read_listed(&folder.join(name), line, |text, words| {
                        if !matches!(program, "make" | "gmake" | "just") {
                            return (String::new(), script(text));
                        }
                        let (names, lines) = reached(text, words);
                        (names, script(&lines))
                    });
                }
            }
            for name in PYTEST {
                if runs("pytest") || runs("py.test") {
                    let options = |text: &str, _: &[String]| (String::new(), addopts(text));
                    self.read_listed(&folder.join(name), line, options);
                }
            }
        }
        if PACKAGES.into_iter().any(runs) || runs("node") && words.contains("--run") {
            self.packages(line, &folders);
        }
    }

    /// The line's own folders, and each one that a word names.
    fn folders(&self, line: &Line, words: &BTreeSet<&str>) -> Vec<PathBuf> {
        let mut folders = line.folders.clone();
        for own in &line.folders {
            for word in words {
                let word = word.rsplit('=').next().unwrap_or(word);
                if let Some(path) = joined(own, word)
                    && !folders.contains(&path)
                    && self.files.holds_folder(&path)
                {
                    folders.push(path);
                }
            }
        }
        folders
    }

    fn lists(&self, path: &Path) -> bool {
        let file = self.files.file(path);
        file.is_some_and(|file| matches!(file.kind, Kind::File | Kind::Link))
    }

    fn is_script(&self, path: &Path) -> bool {
        let ending = path.extension().and_then(|ending| ending.to_str());
        let executable = self.files.file(path).is_some_and(|file| file.executable);
        executable || ending.is_none_or(|ending| SCRIPTS.contains(&ending))
    }

    fn read_listed(
        &mut self,
        path: &Path,
        line: &Line,
        words: impl FnOnce(&str, &[String]) -> (String, Vec<String>),
    ) {
        if self.lists(path) {
            self.read(path, line, words);
        }
    }

    /// Follows the file at `path` once for each choice that `words` makes in it.
    fn read(
        &mut self,
        path: &Path,
        line: &Line,
        words: impl FnOnce(&str, &[String]) -> (String, Vec<String>),
    ) {
        let shown = path.to_string_lossy().into_owned();
        let text = regular::read(&self.files.root().join(path), LARGEST)
            .ok()
            .flatten();
        let text = text.and_then(|bytes| String::from_utf8(bytes).ok());
        let Some(text) = text.filter(|_| line.depth < DEEPEST) else {
            self.found.git = true;
            return;
        };
        self.found.git |= includes_a_variable(&text);
        let (choice, words) = words(&expand(&text, self.env), &line.words);
        if !self.seen.insert(format!("{shown}\n{choice}")) {
            return;
        }
        // A script names files from where it runs, or from where it lies.
        let mut folders = line.folders.clone();
        let own = path.parent().unwrap_or(Path::new("")).to_owned();
        if !folders.contains(&own) {
            folders.push(own);
        }
        self.queue.push(Line {
            words,
            folders,
            depth: line.depth + 1,
            certain: line.certain && shown.ends_with("package.json"),
            from: Some(shown),
        });
    }

    /// The scripts that a package manager starts for `line`: those of the nearest `package.json`,
    /// or of every one when the words ask for other packages.
    fn packages(&mut self, line: &Line, folders: &[PathBuf]) {
        let all = line.words.iter().any(|word| {
            let name = word.split_once('=').map_or(word.as_str(), |(name, _)| name);
            WORKSPACE.contains(&base(name))
        });
        let mut files: Vec<PathBuf> = folders
            .iter()
            .filter_map(|folder| {
                let mut above = folder.ancestors().map(|folder| folder.join("package.json"));
                above.find(|path| self.lists(path))
            })
            .collect();
        if all {
            let every = self.files.paths();
            let every = every.filter(|path| path.file_name().is_some_and(|n| n == "package.json"));
            files = every.map(Path::to_owned).collect();
        }
        for path in files {
            let folder = path.parent().unwrap_or(Path::new("")).to_owned();
            let line = Line {
                words: line.words.clone(),
                folders: vec![folder],
                depth: line.depth,
                from: None,
                certain: line.certain,
            };
            self.read(&path, &line, scripts);
        }
    }
}

/// The names and the words of the scripts in a `package.json` that `words` name. One that cannot
/// be read has none, and the command that names it then fails by itself.
fn scripts(text: &str, words: &[String]) -> (String, Vec<String>) {
    let parsed: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    let scripts = parsed["scripts"].as_object().into_iter().flatten();
    let named = |name: &str| {
        let name = name.strip_prefix("pre").unwrap_or(name);
        let name = name.strip_prefix("post").unwrap_or(name);
        words
            .iter()
            .any(|word| word == name || name == "test" && word == "t")
    };
    let named: Vec<_> = scripts
        .filter(|(name, _)| named(name) || words.contains(name))
        .filter_map(|(name, text)| Some((name.as_str(), text.as_str()?)))
        .collect();
    let names: Vec<_> = named.iter().map(|(name, _)| *name).collect();
    let words = named.iter().flat_map(|(_, text)| split(text)).collect();
    (names.join(" "), words)
}

/// The options that a config file adds to every call of pytest.
fn addopts(text: &str) -> Vec<String> {
    let lines = text
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("addopts"));
    let mut words = Vec::new();
    for (at, line) in lines.enumerate() {
        // The value ends where the next name or section begins.
        let next = !line.starts_with([' ', '\t', ']', '"', '\'']) && !line.trim().is_empty();
        if at > 0 && next {
            break;
        }
        words.extend(script(line));
    }
    words
}

/// A line that takes in a file whose name only a run knows.
fn includes_a_variable(text: &str) -> bool {
    let includes = [
        "include ",
        "-include ",
        "source ",
        ". ",
        "import ",
        "bash ",
        "sh ",
    ];
    let takes = |line: &str| includes.iter().any(|word| line.starts_with(word));
    text.lines()
        .map(str::trim_start)
        .any(|line| takes(line) && line.contains('$'))
}

/// `word` as a path from `folder`, without `.` and `..`. `None` when it leaves the checkout.
fn joined(folder: &Path, word: &str) -> Option<PathBuf> {
    let mut out = folder.to_owned();
    let word = Path::new(word);
    for part in word.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            Component::ParentDir if out.pop() => {}
            _ => return None,
        }
    }
    (out != folder).then_some(out)
}
