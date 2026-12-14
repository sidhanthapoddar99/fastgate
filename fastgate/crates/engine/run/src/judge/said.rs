//! What a tool said in what it printed: the line that names the cause, and the place it points at.

use super::tool_error::ToolError;
use fastgate_diag::{Diagnostic, Location, Severity, codes::run as code};
use fastgate_workspace::config::{Run, RunKind};
use std::path::{Path, PathBuf};

/// Folders inside a project whose files are another's, so no change there is the fix.
const FOREIGN: [&str; 2] = ["node_modules", "site-packages"];
/// The most of a log's end that is read for the reason of a failure.
const TAIL: usize = 64 * 1024;
/// How many lines beside the one that names the error can hold its place.
const NEAR: usize = 8;
/// The last lines shown of a tool that named no error.
const LAST: usize = 3;

/// The folders that the paths in a tool's output are read against.
#[derive(Debug, Clone, Copy)]
pub struct Folders<'a> {
    pub root: &'a Path,
    /// The folder the tool ran in. For Cargo it is the workspace's folder, because the compiler
    /// names files from there wherever Cargo starts.
    pub cwd: &'a Path,
}

impl<'a> Folders<'a> {
    pub fn of(root: &'a Path, run: &'a Run) -> Self {
        let cwd = run.cwd.as_deref().unwrap_or(root);
        let cwd = match &run.kind {
            RunKind::Rust(test) => workspace(&test.build.manifest_declared, root).unwrap_or(cwd),
            _ => cwd,
        };
        Self { root, cwd }
    }

    /// `file`, which the tool names from its own folder, as a path from the project's root. A name
    /// that leads to no file there stays as it is.
    pub fn from_root(self, file: &Path) -> PathBuf {
        let found = self.cwd.join(file);
        match found.strip_prefix(self.root) {
            Ok(own) if found.is_file() => own.to_owned(),
            _ => file.to_owned(),
        }
    }

    /// The project's own file and line that `text` points at. It must be there, because a wrong
    /// place sends the reader to the wrong file. Python prints the deepest call last, the others
    /// print it first. `package` is the Go package of the case, because Go names a file without
    /// its folder.
    pub fn place(self, text: &str, package: Option<&str>) -> Option<Location> {
        let mut last = None;
        for line in text.lines() {
            let line = line.strip_prefix("E ").unwrap_or(line).trim_start();
            let Some((file, number, column)) = named(line) else {
                continue;
            };
            let Some(file) = self.file(file, package) else {
                continue;
            };
            let python = file.extension().is_some_and(|end| end == "py");
            let place = Some(Location {
                line: Some(number),
                column,
                ..Location::file(file)
            });
            if !python {
                return last.or(place);
            }
            last = place;
        }
        last
    }

    /// `file` as a path from the project's root, when it is there and the project's own.
    fn file(self, file: &str, package: Option<&str>) -> Option<PathBuf> {
        let file = file.strip_prefix("file://").unwrap_or(file);
        let in_go = file.ends_with(".go") && !Path::new(file).is_absolute();
        let found = match package.filter(|_| in_go) {
            Some(package) => self.in_module(file, package)?,
            None => self.cwd.join(file),
        };
        if !found.is_file() {
            return None;
        }
        let own = found.strip_prefix(self.root).ok()?.to_owned();
        let foreign = |part: &std::ffi::OsStr| FOREIGN.iter().any(|name| part == *name);
        (!own.iter().any(foreign)).then_some(own)
    }

    /// The path of a file that Go names alone, as a test's message does, or by its package, as a
    /// panic does. The module's name in `go.mod` says which folder the package is.
    fn in_module(self, file: &str, package: &str) -> Option<PathBuf> {
        let above = self.cwd.ancestors();
        let mut above = above.take_while(|folder| folder.starts_with(self.root));
        let (folder, module) = above.find_map(|folder| {
            let text = std::fs::read_to_string(folder.join("go.mod")).ok()?;
            let module = text.lines().find_map(|line| line.strip_prefix("module "))?;
            Some((folder, module.trim().trim_matches('"').to_owned()))
        })?;
        // The case of a target's part names the part first.
        let package = package.rsplit("::").next()?;
        let whole = match file.contains('/') {
            true => file.to_owned(),
            false => format!("{package}/{file}"),
        };
        Some(folder.join(whole.strip_prefix(&module)?.strip_prefix('/')?))
    }
}

/// The folder of the workspace that `manifest` belongs to, which holds its lockfile.
fn workspace<'a>(manifest: &'a Path, root: &Path) -> Option<&'a Path> {
    let mut above = manifest.ancestors().skip(1);
    above.find(|folder| folder.starts_with(root) && folder.join("Cargo.lock").is_file())
}

/// The file, line and column that a line of output names: `file:12:3`, Python's
/// `File "file", line 12` and Babel's `SyntaxError: file: text (12:3)`.
fn named(line: &str) -> Option<(&str, u32, Option<u32>)> {
    if let Some(rest) = line.strip_prefix("File \"") {
        let (file, rest) = rest.split_once("\", line ")?;
        let end = rest.find(|c: char| !c.is_ascii_digit());
        return Some((file, rest[..end.unwrap_or(rest.len())].parse().ok()?, None));
    }
    if let Some(rest) = line.strip_prefix("SyntaxError: ")
        && let Some((file, text)) = rest.split_once(": ")
        && let Some((_, place)) = text
            .strip_suffix(')')
            .and_then(|text| text.rsplit_once('('))
        && let Some((line, column)) = place.split_once(':')
    {
        return Some((file, line.parse().ok()?, column.parse().ok()));
    }
    let words = line.split(|c: char| c.is_whitespace() || "()[]\"'`".contains(c));
    words.into_iter().find_map(|word| {
        let (rest, last) = word.trim_end_matches([':', ',']).rsplit_once(':')?;
        let last = last.parse().ok()?;
        match rest.rsplit_once(':') {
            Some((file, line)) if line.parse::<u32>().is_ok() => {
                Some((file, line.parse().ok()?, Some(last)))
            }
            _ => Some((rest, last, None)),
        }
    })
}

/// Whether `line` opens with a word for an error, as in `error: no such file`, `mise ERROR no
/// version` and `SyntaxError: bad token`.
pub fn names_an_error(line: &str) -> bool {
    let line = line.trim_start();
    let opens = ["error:", "error[", "fatal:", "ERROR:"];
    let word = |text: &str| !text.contains(char::is_whitespace) && !text.is_empty();
    opens.iter().any(|open| line.starts_with(open))
        || (line.split_once(" ERROR ")).is_some_and(|(tool, _)| word(tool))
        || (line.split_once("Error: ")).is_some_and(|(kind, _)| {
            kind.is_empty() || word(kind) || kind.ends_with("] ") && word(kind.trim_end())
        })
}

/// What a failed case printed, with the line that names the cause first.
pub fn lead(mut lines: Vec<&str>) -> Vec<&str> {
    // For a file that does not load, pytest prints every call that led there and marks the lines
    // of the error itself.
    let loading = lines.first().is_some_and(|line| {
        line.starts_with("ImportError while importing")
            || line.contains(".py:") && line.contains(": in ")
    });
    if loading {
        let own = lines.iter().filter_map(|line| line.strip_prefix("E   "));
        let own: Vec<_> = own.collect();
        if let Some(at) = own.iter().rposition(|line| names_an_error(line)) {
            lines = own;
            lines.rotate_left(at);
        }
        return lines;
    }
    // Jest prints its advice before the parser's error.
    let parser = |line: &&str| line.trim_start().starts_with("SyntaxError: ");
    if !lines.first().is_some_and(|line| names_an_error(line))
        && let Some(at) = lines.iter().position(parser)
    {
        lines.rotate_left(at);
    }
    lines
}

/// How far a target came before its tool ended with a failure that no case explains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reached {
    /// Its tests never started.
    Nothing,
    /// Its tests started, and no case was reported.
    Tests,
    Cases,
}

/// Why the last tool of `log` ended as it did: the line that names its error with the place near
/// it, or else the last lines it printed. Before the tests start, the last lines can be those of
/// a tool that worked. Once cases ran, an error line can be the output of one that passed.
fn ended(log: &str, folders: Folders<'_>, reached: Reached) -> Option<ToolError> {
    let start = log.rfind("\n$ ").map_or(0, |at| at + 1);
    let lines: Vec<&str> = (log[start..].lines().map(str::trim))
        .filter(|line| !line.is_empty() && !is_ours(line))
        .collect();
    if reached != Reached::Cases
        && let Some(at) = lines.iter().position(|line| names_an_error(line))
    {
        let near = &lines[at..lines.len().min(at + NEAR)];
        let before = &lines[at.saturating_sub(NEAR)..at];
        let first = match near {
            // Such as `Error: Build failed with 1 error:`.
            [first, next, ..] if first.ends_with(':') => format!("{first} {next}"),
            _ => near[0].to_owned(),
        };
        let help = near.iter().find(|line| line.starts_with("help: "));
        let text = help.map_or_else(|| first.clone(), |help| format!("{first} ({help})"));
        return Some(ToolError {
            text,
            // Node prints the place above its error, every other tool below.
            place: (folders.place(&near.join("\n"), None))
                .or_else(|| folders.place(&before.join("\n"), None)),
        });
    }
    let last = lines[lines.len().saturating_sub(LAST)..].join(" ");
    (reached != Reached::Nothing).then_some(ToolError {
        text: last,
        place: None,
    })
}

/// Whether fastgate wrote `line` into the log: a command it started, or how that ended.
fn is_ours(line: &str) -> bool {
    ["$ ", "exit Some(", "exit None"]
        .iter()
        .any(|open| line.starts_with(open))
}

/// Gives the first fault of a target that ended without its result the tool's own words from the
/// log.
pub(crate) fn explain(diags: &mut [Diagnostic], log: &Path, reached: Reached, at: Folders<'_>) {
    let codes = match reached {
        Reached::Nothing => [&code::NOT_RUN, &code::CANNOT_START],
        Reached::Tests | Reached::Cases => [&code::NO_REPORT, &code::EXIT_DISAGREES],
    };
    let first = diags.iter_mut().find(|d| {
        d.severity == Severity::Error
            && codes.iter().any(|code| d.code.id == code.id)
            && d.tool_error.is_none()
    });
    let Some((fault, log)) = first.zip(tail(log)) else {
        return;
    };
    let mut exits = log.lines().filter(|line| line.starts_with("exit "));
    let failed = (exits.next_back()).is_some_and(|line| !line.starts_with("exit Some(0)"));
    if failed || reached != Reached::Nothing {
        *fault = ToolError::explain(ended(&log, at, reached), fault.clone());
        // The last lines can hold a time, and the history compares these words between runs.
        fault.tool_error = fault.tool_error.take().filter(|said| names_an_error(said));
    }
}

/// The end of the log at `path`, which a tool can fill with more than is worth reading.
pub(crate) fn tail(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(TAIL as u64)))
        .ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL as u64).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests;
