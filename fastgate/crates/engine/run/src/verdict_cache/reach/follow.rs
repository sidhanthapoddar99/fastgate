//! Which files a line of words leads to.

use super::recipes::reached;
use super::{DEEPEST, Line, Origin, Reader, argv, base, expand, python, script, source::Source};

use super::Checkout;
use fastgate_base::path::canonical;
use std::collections::BTreeSet;
mod package;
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
const PACKAGES: [&str; 10] = [
    "bun",
    "lerna",
    "npm",
    "npm-run-all",
    "run-s",
    "run-p",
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

/// Whether the ending of `path` says that it is run and not read.
pub(in crate::verdict_cache) fn ends_as_script(path: &Path) -> bool {
    let ending = path.extension().and_then(|ending| ending.to_str());
    ending.is_some_and(|ending| SCRIPTS.contains(&ending))
}

impl Reader<'_> {
    pub(super) fn follow(&mut self, line: &Line) {
        let words: BTreeSet<&str> = line.words.iter().map(String::as_str).collect();
        let folders = self.folders(line, &words);
        let program = &line.words[0];
        let tools: BTreeSet<_> = if line.origin != Origin::Call {
            words.iter().map(|w| base(w)).collect()
        } else {
            [base(program)].into()
        };
        let runs = |name: &str| tools.contains(name);
        // Without a parser for the source language, retain conservative script recursion.
        let mut scripts = if line.origin != Origin::Call {
            words.iter().copied().collect()
        } else {
            vec![program.as_str()]
        };
        scripts.extend(argv::preloads(&line.words));
        if let argv::Action::Script(path) = argv::action(&line.words) {
            scripts.push(path);
        }
        // Only a script that a command starts with was there before it: a later part of its line may
        // run what an earlier one wrote. The program itself counts with the tools.
        if (line.origin, line.depth, line.inline) == (Origin::Call, 0, 0) {
            let found = scripts[1..]
                .iter()
                .flat_map(|word| self.unlisted(line, word));
            let found: Vec<_> = found.map(|path| (line.entry, path)).collect();
            self.found.unlisted.extend(found);
        }
        let modules = python::started(&line.words).filter(|_| line.origin == Origin::Call);
        let modules = modules.into_iter().flatten().collect::<Vec<_>>();
        scripts.extend(modules.iter().map(String::as_str));
        for folder in &folders {
            for word in &scripts {
                self.script_in(folder, word, line);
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

    /// The file that `word` names from the line's own folder, when Git does not list it.
    fn unlisted(&self, line: &Line, word: &str) -> Option<PathBuf> {
        let path = joined(self.files, line.folders.first()?, word)?;
        let here = || self.files.root().join(&path).is_file();
        (!self.lists(&path) && !fastgate_base::forbidden(&path) && here()).then_some(path)
    }

    fn script_in(&mut self, folder: &Path, word: &str, line: &Line) {
        if folder.as_os_str().is_empty() && !word.starts_with('.') && is_plain_relative(word) {
            let path = Path::new(word);
            if self.lists(path) && self.is_script(path) {
                self.read(path, line, Mode::Script);
            }
            return;
        }
        // `$TOP/lib.sh` is `/lib.sh` here when only the run knows `TOP`.
        let path = joined(self.files, folder, word)
            .or_else(|| joined(self.files, folder, word.trim_start_matches('/')));
        let Some(path) = path else {
            return;
        };
        if self.lists(&path) && self.is_script(&path) {
            self.read(&path, line, Mode::Script);
        } else if (word.starts_with('.') || Path::new(word).is_absolute())
            && path.extension().is_none()
            && matches!(base(&line.words[0]), "node" | "bun" | "deno")
        {
            for ext in ["js", "ts", "cjs", "mjs", "tsx", "jsx"] {
                for candidate in [
                    path.with_extension(ext),
                    path.join("index").with_extension(ext),
                ] {
                    if self.lists(&candidate) {
                        self.read(&candidate, line, Mode::Script);
                    }
                }
            }
        }
    }

    /// The line's own folders, and each one that a word names.
    fn folders(&self, line: &Line, words: &BTreeSet<&str>) -> Vec<PathBuf> {
        let mut folders = line.folders.clone();
        for own in &line.folders {
            let at_root = own.as_os_str().is_empty();
            for word in words {
                let word = word.rsplit('=').next().unwrap_or(word);
                if at_root && is_plain_relative(word) {
                    let path = Path::new(word);
                    if self.files.holds_folder(path) && !folders.iter().any(|f| f == path) {
                        folders.push(path.to_owned());
                    }
                    continue;
                }
                if let Some(path) = joined(self.files, own, word)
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
        self.files.lists(path)
    }

    fn is_script(&self, path: &Path) -> bool {
        self.files.executable(path) || path.extension().is_none() || ends_as_script(path)
    }

    fn read(&mut self, path: &Path, parent: &Line, mode: Mode) {
        if !self.lists(path) {
            return;
        }
        if parent.depth >= DEEPEST {
            self.uncertain(parent, 1);
            return;
        }
        let Some(source) = self.sources.get(self.files, path) else {
            if self.files.omits(path) {
                self.found.needs_checkout = true;
            } else {
                self.uncertain(parent, 1);
            }
            return;
        };
        self.found.sources.insert(path.to_owned());
        if parent.proof.is_some() {
            self.found.data_files.insert(self.files.root().join(path));
        }
        let shown = path.to_string_lossy().into_owned();
        if parent.proof.is_none()
            && !matches!(mode, Mode::Package)
            && let Some(caller) = parent.caller()
        {
            self.callers
                .entry(shown.clone())
                .or_default()
                .insert(caller);
        }
        let mut folders = parent.folders.clone();
        let own = path.parent().unwrap_or(Path::new("")).to_owned();
        if !folders.contains(&own) {
            folders.push(own);
        }
        let mut line = Line {
            entry: parent.entry,
            words: Vec::new(),
            settings: parent.settings.clone(),
            folders,
            depth: parent.depth + 1,
            certain: parent.certain && matches!(mode, Mode::Package),
            started: parent.started && parent.origin == Origin::Call,
            from: Some(shown.clone()),
            task: None,
            origin: Origin::Call,
            proof: parent.proof.clone(),
            inline: 0,
            terminal: parent.terminal
                && parent.depth == 0
                && parent.inline == 0
                && matches!(argv::action(&parent.words),argv::Action::Script(arg)
                    if parent.folders.first().and_then(|cwd|joined(self.files,cwd,arg)).as_deref()==Some(path)),
        };
        self.modules(path, &line);
        match source.as_ref() {
            Source::Package(scripts) if matches!(mode, Mode::Package) => {
                self.package_tasks(parent, &line, scripts);
            }
            Source::Program(calls) if self.first(shown, &mut line) => self.commands(&line, calls),
            Source::Other(text) => self.other(&mut line, mode, text, &parent.words),
            _ => {}
        }
    }

    fn other(&mut self, line: &mut Line, mode: Mode, text: &str, words: &[String]) {
        let shown = line.from.as_deref().unwrap_or_default();
        self.found.git |= includes_a_variable(text);
        let text = expand(text, self.envs[line.entry]);
        if matches!(mode, Mode::Make) {
            let (choices, lines) = reached(&text, words);
            if self.first(format!("{shown}\n{choices}"), line) {
                let lines = lines
                    .lines()
                    .map(|l| l.trim_start().trim_start_matches(['@', '-', '+']))
                    .collect::<Vec<_>>();
                self.commands(line, &self.sources.shell(&lines.join("\n")));
            }
        } else if self.first(shown.to_owned(), line) {
            let words = if matches!(mode, Mode::Pytest) {
                addopts(&text)
            } else {
                script(&text)
            };
            self.enqueue(Line {
                words,
                origin: Origin::Source,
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

/// Whether `word` is already a normalized relative path with no `.`, `..`, `\\`, `//`, or edge `/`.
fn is_plain_relative(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with('/')
        && !word.ends_with('/')
        && !word.contains('\\')
        && !word.contains("//")
        && word != "."
        && word != ".."
        && !word.starts_with("./")
        && !word.starts_with("../")
        && !word.contains("/./")
        && !word.contains("/../")
        && !word.ends_with("/.")
        && !word.ends_with("/..")
}

/// `word` as a path from `folder`, or from the checkout's top for the whole path of something in it,
/// without `.` and `..`. `None` when it leaves the checkout.
pub(super) fn joined(files: &dyn Checkout, folder: &Path, word: &str) -> Option<PathBuf> {
    if word.is_empty() {
        return None;
    }
    let word_path = Path::new(word);
    let of_top = |path: &Path| Some(path.strip_prefix(files.root()).ok()?.to_owned());
    let (mut out, own_buf);
    let own: &Path = if word_path.is_absolute() {
        // A whole path may lead to the checkout through a link.
        own_buf = of_top(word_path).or_else(|| of_top(&canonical(word_path).ok()?))?;
        out = PathBuf::new();
        &own_buf
    } else {
        out = folder.to_owned();
        word_path
    };
    for part in own.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            Component::ParentDir if out.pop() => {}
            _ => return None,
        }
    }
    (out != folder).then_some(out)
}
