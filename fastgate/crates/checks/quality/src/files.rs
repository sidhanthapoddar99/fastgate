//! The index supplies names and Git attributes. Contents come from regular
//! files beneath the project, including any uncommitted edits.

use crate::{Code, Place, invalid, scope};
use fastgate_base::fs::Beneath;
use fastgate_diag::{Diagnostic, Result, codes::git::GIT_FAILED};
use fastgate_workspace::{boundary, git::Repo, imports};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Code(usize),
    Test(usize),
    Deleted { test: bool },
}

#[derive(Default)]
pub(super) struct Files {
    pub(super) report: Code,
    /// Full Git names, kept as bytes so two different names can never share a count.
    pub(super) names: HashMap<Vec<u8>, Kind>,
    tests: Vec<String>,
}

pub(super) fn read(repo: &Repo) -> Result<Files> {
    let paths = repo.read(&[
        "--no-optional-locks",
        "ls-files",
        "-z",
        "--cached",
        "--deduplicate",
        "--",
        &scope(repo),
        ":(exclude,attr:linguist-generated)",
        ":(exclude,attr:linguist-generated=true)",
        ":(exclude,attr:linguist-vendored)",
        ":(exclude,attr:linguist-vendored=true)",
    ])?;
    let root = Beneath::open(&repo.top.join(&repo.prefix)).map_err(|e| failure(&repo.prefix, e))?;
    let mut files = Files::default();
    for name in paths.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let relative = name
            .strip_prefix(repo.prefix.as_bytes())
            .ok_or_else(|| invalid("git ls-files"))?;
        files.visit(&root, name, relative)?;
    }
    let report = &mut files.report;
    report.parts.sort_unstable();
    report.parts.dedup();
    for i in 0..report.places.len() {
        let part = report.part_of(&report.places[i].path).to_owned();
        report.places[i].part = part;
    }
    Ok(files)
}

impl Files {
    fn visit(&mut self, root: &Beneath, name: &[u8], relative: &[u8]) -> Result<()> {
        let path = display(relative);
        let (folder, file) = path.rsplit_once('/').unwrap_or((".", &path));
        if manifest(file) {
            let present = native(relative)
                .and_then(|p| root.regular(p))
                .map_err(|e| failure(&path, e))?;
            if present == Some(true) {
                self.report.parts.push(folder.to_owned());
            }
        } else if source(&path) {
            let size = native(relative).and_then(|p| lines(root, p));
            match size {
                Ok(Some(lines)) => {
                    let kind = self.add(path, lines);
                    self.names.insert(name.to_owned(), kind);
                }
                Ok(None) => {}
                Err(_) => self.report.unread.push(path),
            }
        }
        Ok(())
    }

    fn add(&mut self, path: String, lines: u64) -> Kind {
        let (kind, amount) = if test(&path) {
            let id = self.tests.len();
            self.tests.push(path);
            (Kind::Test(id), &mut self.report.tests)
        } else {
            let id = self.report.places.len();
            self.report.places.push(Place {
                path,
                part: String::new(),
                lines,
                changes: 0,
                weeks: Vec::new(),
            });
            (Kind::Code(id), &mut self.report.code)
        };
        amount.lines += lines;
        amount.files += 1;
        kind
    }

    /// A deleted file still contributes its removals to growth. Reuse of the
    /// same name in a later commit belongs to a different file.
    pub(super) fn deleted(&mut self, name: &[u8], relative: &[u8]) {
        let path = display(relative);
        if source(&path) {
            self.names
                .insert(name.to_owned(), Kind::Deleted { test: test(&path) });
        }
    }

    pub(super) fn binary(&mut self, kind: Kind) {
        let path = match kind {
            Kind::Code(id) => &self.report.places[id].path,
            Kind::Test(id) => &self.tests[id],
            Kind::Deleted { .. } => return,
        };
        self.report.unread.push(path.clone());
    }
}

fn failure(path: &str, e: io::Error) -> Box<Diagnostic> {
    Diagnostic::error(&GIT_FAILED, format!("could not inspect {path}: {e}")).boxed()
}

fn manifest(name: &str) -> bool {
    matches!(
        name,
        "Cargo.toml" | "package.json" | "pyproject.toml" | "go.mod" | "CMakeLists.txt"
    ) || name.ends_with(".csproj")
}

fn source(path: &str) -> bool {
    boundary::is_code(path)
        && !path
            .split('/')
            .any(|part| matches!(part, "vendor" | "third_party" | "node_modules"))
}

fn test(path: &str) -> bool {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let (stem, end) = name.rsplit_once('.').unwrap_or((name, ""));
    name == "tests.rs"
        || ["_test", "_tests", "_spec"]
            .iter()
            .any(|mark| stem.ends_with(mark))
        || imports::js::is_test_file(path)
        || imports::python::is_test_file(path)
        || folder.split('/').any(|part| {
            matches!(
                part,
                "test" | "tests" | "testdata" | "__tests__" | "fixtures" | "benches" | "e2e"
            ) || (end == "rs" && part == "examples")
        })
}

fn lines(root: &Beneath, path: &Path) -> io::Result<Option<u64>> {
    let file = match root.open_regular(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut input = BufReader::new(file);
    let mut line = Vec::new();
    let mut count = 0;
    while input.read_until(b'\n', &mut line)? != 0 {
        if count < 10 && generated(&line) {
            return Ok(None);
        }
        if line.contains(&0) {
            return Err(io::Error::other("binary source file"));
        }
        count += 1;
        line.clear();
    }
    Ok(Some(count))
}

fn generated(line: &[u8]) -> bool {
    let line = String::from_utf8_lossy(line);
    line.contains("@generated")
        || line
            .split_once("Code generated ")
            .is_some_and(|(_, tail)| tail.contains("DO NOT EDIT"))
}

#[cfg(unix)]
fn native(bytes: &[u8]) -> io::Result<&Path> {
    use std::os::unix::ffi::OsStrExt;
    Ok(Path::new(std::ffi::OsStr::from_bytes(bytes)))
}

#[cfg(windows)]
fn native(bytes: &[u8]) -> io::Result<&Path> {
    std::str::from_utf8(bytes)
        .map(Path::new)
        .map_err(io::Error::other)
}

/// Preserve UTF-8 (including literal tabs) and distinguish a bad byte from
/// both a replacement character and a backslash escape written in a name.
fn display(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut name = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        name.push_str(&chunk.valid().replace('\\', "\\\\"));
        for byte in chunk.invalid() {
            write!(name, "\\x{byte:02x}").expect("writing to a string");
        }
    }
    name
}
