//! Which files a line of words leads to.

use super::recipes::reached;
use super::{DEEPEST, Line, Reader, argv, base, expand, script, shell, source::Source};

use fastgate_cache::files::Kind;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// The endings of files that are run and not read.
#[rustfmt::skip]
const SCRIPTS: [&str; 22] = [
    "bash", "bat", "cjs", "cmd", "cts", "fish", "js", "jsx", "tsx", "just", "lua", "mjs", "mk", "mts", "php",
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

#[derive(Clone, Copy)]
enum Mode {
    Script,
    Make,
    Config,
    Pytest,
    Package,
}

impl Reader<'_> {
    pub(super) fn follow(&mut self, line: &Line) {
        let words: BTreeSet<&str> = line.words.iter().map(String::as_str).collect();
        let folders = self.folders(line, &words);
        let program = &line.words[0];
        let runs = |name: &str| base(program) == name;
        if line.opaque {
            return;
        }
        let mut scripts = vec![program.as_str()];
        if let argv::Action::Script(path) = argv::action(&line.words) {
            scripts.push(path);
        }
        for folder in &folders {
            for word in &scripts {
                if let Some(path) = joined(folder, word.trim_start_matches('/'))
                    && self.lists(&path)
                    && self.is_script(&path)
                {
                    self.read(&path, line, Mode::Script);
                }
            }
            for (tool, names) in RUNNERS {
                if runs(tool) {
                    let mode = if matches!(tool, "make" | "gmake" | "just") {
                        Mode::Make
                    } else {
                        Mode::Config
                    };
                    for name in names {
                        self.read(&folder.join(name), line, mode);
                    }
                }
            }
            if runs("pytest") || runs("py.test") {
                for name in PYTEST {
                    self.read(&folder.join(name), line, Mode::Pytest);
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

    fn read(&mut self, path: &Path, parent: &Line, mode: Mode) {
        if !self.lists(path) {
            return;
        }
        if parent.depth >= DEEPEST {
            self.found.git = true;
            return;
        }
        let Some(source) = self.sources.get(self.files, path) else {
            self.found.git = true;
            return;
        };
        let shown = path.to_string_lossy().into_owned();
        if let Some(caller) = &parent.from {
            self.callers
                .entry(shown.clone())
                .or_default()
                .insert(caller.clone());
        }
        let mut folders = parent.folders.clone();
        let own = path.parent().unwrap_or(Path::new("")).to_owned();
        if !folders.contains(&own) {
            folders.push(own);
        }
        let line = Line {
            words: Vec::new(),
            settings: Vec::new(),
            folders,
            depth: parent.depth + 1,
            certain: parent.certain && matches!(mode, Mode::Package),
            from: Some(shown.clone()),
            opaque: false,
        };
        match source.as_ref() {
            Source::Package(scripts) if matches!(mode, Mode::Package) => {
                for (name, script) in scripts {
                    if named(name, &parent.words) && self.seen.insert(format!("{shown}\n{name}")) {
                        self.commands(&line, script.calls());
                    }
                }
            }
            Source::Program(calls) if self.seen.insert(shown.clone()) => {
                self.commands(&line, calls)
            }
            Source::Other(text) => self.other(&line, mode, text, &parent.words),
            _ => {}
        }
    }

    fn other(&mut self, line: &Line, mode: Mode, text: &str, words: &[String]) {
        let shown = line.from.as_deref().unwrap_or_default();
        self.found.git |= includes_a_variable(text);
        let text = expand(text, self.env);
        if matches!(mode, Mode::Make) {
            let (choices, lines) = reached(&text, words);
            if self.seen.insert(format!("{shown}\n{choices}")) {
                let lines = lines
                    .lines()
                    .map(|l| l.trim_start().trim_start_matches(['@', '-', '+']))
                    .collect::<Vec<_>>();
                self.commands(line, &shell::parse(&lines.join("\n")));
            }
        } else if self.seen.insert(shown.to_owned()) {
            let words = if matches!(mode, Mode::Pytest) {
                addopts(&text)
            } else {
                script(&text)
            };
            self.enqueue(Line {
                words,
                opaque: true,
                ..line.clone()
            });
        }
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
                folders: vec![folder],
                ..line.clone()
            };
            self.read(&path, &line, Mode::Package);
        }
    }
}

fn named(name: &str, words: &[String]) -> bool {
    let task = name
        .strip_prefix("pre")
        .or_else(|| name.strip_prefix("post"))
        .unwrap_or(name);
    argv::task(words)
        .is_some_and(|word| word == name || word == task || task == "test" && word == "t")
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
pub(super) fn joined(folder: &Path, word: &str) -> Option<PathBuf> {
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
