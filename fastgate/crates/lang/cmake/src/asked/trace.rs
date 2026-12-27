//! Reads CMake's trace: one JSON line for each command it ran, with every variable filled in.

use serde::Deserialize;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};

/// What the commands of one configure call asked for, by whole paths.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Seen {
    /// The files and folders that it read or looked for.
    pub read: BTreeSet<PathBuf>,
    /// Unambiguous read-access questions, before subtracting real reads.
    pub probes: BTreeSet<PathBuf>,
    /// The folders whose names it listed, and whether it went below them.
    pub listed: BTreeMap<PathBuf, bool>,
    /// The files that it wrote.
    pub written: BTreeSet<PathBuf>,
    /// It started a program that was pointed at the checkout, which may have read any file there.
    pub starts: bool,
}

#[derive(Deserialize)]
struct Line<'a> {
    #[serde(borrow)]
    args: Vec<Cow<'a, str>>,
    #[serde(borrow)]
    cmd: Cow<'a, str>,
    #[serde(borrow)]
    file: Cow<'a, str>,
    global_frame: usize,
}

/// Forms of `file()` that take nothing from a file. Any other form may, a later CMake's too.
const READ_NOTHING: [&str; 13] = [
    "APPEND",
    "CHMOD",
    "CHMOD_RECURSE",
    "CONFIGURE",
    "DOWNLOAD",
    "LOCK",
    "MAKE_DIRECTORY",
    "RELATIVE_PATH",
    "REMOVE",
    "REMOVE_RECURSE",
    "TOUCH",
    "TOUCH_NOCREATE",
    "WRITE",
];

/// Reads `trace`, the trace of a project at `root` by the CMake whose own files lie in `cmake`.
pub(super) fn read(trace: &Path, root: &Path, cmake: Option<&Path>) -> Result<Seen, String> {
    let failed = |why: &dyn std::fmt::Display| format!("CMake's trace {}: {why}", trace.display());
    let file = File::open(trace).map_err(|why| failed(&why))?;
    let mut reader = Reader {
        root: root.display().to_string(),
        cmake,
        ..Reader::default()
    };
    // The first line gives the trace's own version.
    for line in BufReader::new(file).lines().skip(1) {
        let line = line.map_err(|why| failed(&why))?;
        let line: Line<'_> = serde_json::from_str(&line).map_err(|why| failed(&why))?;
        reader.line(&line);
    }
    Ok(reader.seen)
}

#[derive(Default)]
struct Reader<'a> {
    root: String,
    cmake: Option<&'a Path>,
    /// The file that each running command stands in, the outermost first.
    stack: Vec<PathBuf>,
    seen: Seen,
}

impl Reader<'_> {
    fn line(&mut self, line: &Line<'_>) {
        self.stack.truncate(line.global_frame.saturating_sub(1));
        self.stack.push(PathBuf::from(&*line.file));
        // An argument may be a list, which CMake joins with this sign.
        let args: Vec<&str> = line.args.iter().flat_map(|arg| arg.split(';')).collect();
        match &*line.cmd.to_ascii_lowercase() {
            "file" => self.file(&args),
            "if" | "elseif" | "while" if self.probe(line) => {}
            "if" | "elseif" | "while" => {
                let asks = |arg: &&str| *arg == "EXISTS" || arg.starts_with("IS_");
                if args.iter().any(asks) {
                    self.files(args.iter().filter(|arg| Path::new(arg).is_absolute()));
                }
            }
            // CMake names one that it found, but not one that was missing and may come.
            "include" | "configure_file" => {
                let given = args.first().filter(|arg| arg.contains(['.', '/']));
                let places = self.places(given);
                places.into_iter().for_each(|path| self.reads(path));
                if line.cmd.eq_ignore_ascii_case("configure_file") {
                    self.wrote(args.get(1));
                }
            }
            "aux_source_directory" => self.list(args.first(), false),
            "try_compile" | "try_run" => self.files(&args),
            "find_file" | "find_path" | "find_library" | "find_program" | "find_package" => {
                let root = self.root.clone();
                for folder in args.iter().filter(|arg| arg.starts_with(&root)) {
                    self.lists(PathBuf::from(*folder), false);
                }
            }
            "execute_process" | "exec_program" => {
                self.seen.starts |= args.iter().any(|arg| arg.contains(&self.root));
                self.files(&args);
            }
            _ => {}
        }
    }

    /// Keep the original arguments. Splitting a list can turn a compound condition
    /// into a different question, or change the spelling of the file being tested.
    fn probe(&mut self, line: &Line<'_>) -> bool {
        let [op, operand] = line.args.as_slice() else {
            return false;
        };
        let path = Path::new(&**operand);
        if op != "EXISTS" || operand.contains(';') || !path.starts_with(&self.root) {
            return false;
        }
        if !path.is_absolute()
            || path.components().any(|part| part == Component::ParentDir)
            || path.components().collect::<PathBuf>().as_os_str() != path.as_os_str()
        {
            return false;
        }
        self.seen.probes.insert(path.to_owned());
        true
    }

    fn file(&mut self, args: &[&str]) {
        let Some((form, rest)) = args.split_first() else {
            return;
        };
        match *form {
            "GLOB" | "GLOB_RECURSE" => {
                let deep = *form == "GLOB_RECURSE";
                // The first names the variable.
                for pattern in rest.iter().skip(1) {
                    self.list(Some(pattern), deep);
                }
            }
            "COPY" | "INSTALL" => {
                self.files(rest);
                // Every file of a folder is copied with it.
                for path in self.places(rest) {
                    if path.is_dir() {
                        let _ = crate::changes::walk(&path, &mut |file, _| self.reads(file));
                        self.lists(path, true);
                    }
                }
            }
            form if READ_NOTHING.contains(&form) => self.wrote(rest.first()),
            "GENERATE" => {
                self.files(rest);
                self.wrote(rest.get(1));
            }
            _ => self.files(rest),
        }
    }

    /// Notes each of `args` that is a whole path, or the name of a file that is there.
    fn files<'s>(&mut self, args: impl IntoIterator<Item = &'s &'s str>) {
        for arg in args {
            let whole = Path::new(arg).is_absolute();
            for path in self.places([arg]) {
                if whole || path.is_file() {
                    self.reads(path);
                }
            }
        }
    }

    /// CMake's own scripts ask about the system, such as the compiler's libraries. That is part of
    /// what the compiler is, and no file of the project's.
    fn counts(&self, path: &Path) -> bool {
        let script = self.stack.last();
        let own =
            script.is_some_and(|file| self.cmake.is_some_and(|cmake| file.starts_with(cmake)));
        !own || path.starts_with(&self.root)
    }

    fn reads(&mut self, path: PathBuf) {
        if self.counts(&path) {
            self.seen.read.insert(path);
        }
    }

    fn lists(&mut self, folder: PathBuf, deep: bool) {
        if self.counts(&folder) {
            *self.seen.listed.entry(folder).or_default() |= deep;
        }
    }

    /// Notes the folder in which `pattern` starts to look.
    fn list(&mut self, pattern: Option<&&str>, deep: bool) {
        for path in self.places(pattern) {
            let mut folder = PathBuf::new();
            let mut rest = path.components().peekable();
            let plain = |part: &Component<'_>| {
                !part.as_os_str().to_string_lossy().contains(['*', '?', '['])
            };
            while let Some(part) = rest.next_if(plain) {
                folder.push(part);
            }
            let deep = deep || rest.count() > 1;
            self.lists(folder, deep);
        }
    }

    fn wrote(&mut self, arg: Option<&&str>) {
        let places = self.places(arg);
        self.seen.written.extend(places);
    }

    /// Where each of `args` may lie. CMake reads a short path from the folder of the project's text
    /// that it works on, and a function may stand in another one.
    fn places<'s>(&self, args: impl IntoIterator<Item = &'s &'s str>) -> Vec<PathBuf> {
        let lists = |file: &&PathBuf| {
            file.file_name()
                .is_some_and(|name| name == "CMakeLists.txt")
        };
        let project = self.stack.iter().rev().find(lists);
        let folders: BTreeSet<&Path> = project
            .into_iter()
            .chain(self.stack.last())
            .filter_map(|file| file.parent())
            .collect();
        let args = args.into_iter().filter(|arg| !arg.is_empty());
        let mut places = Vec::new();
        for arg in args {
            if Path::new(arg).is_absolute() {
                places.push(PathBuf::from(*arg));
            } else {
                places.extend(folders.iter().map(|folder| folder.join(arg)));
            }
        }
        places
    }
}
