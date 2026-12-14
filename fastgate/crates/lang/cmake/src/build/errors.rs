//! The first error in what CMake, a compiler or a linker printed.

use fastgate_diag::{Diagnostic, Location};
use fastgate_run::judge::tool_error::{ToolError, link_error};

/// The most lines kept for the search. An error after them is found in the log alone.
const MOST_LINES: usize = 100_000;

/// What one step of the build printed.
#[derive(Default)]
pub(super) struct Printed(Vec<String>);

impl Printed {
    pub(super) fn line(&mut self, line: &str) {
        if self.0.len() < MOST_LINES {
            self.0.push(line.to_owned());
        }
    }

    /// `failure` with the first error as its reason: CMake's own or a compiler's, else the
    /// linker's. `redact` gives the text as the report may show it.
    pub(super) fn explain(
        self,
        redact: &dyn Fn(&str) -> String,
        failure: Diagnostic,
    ) -> Diagnostic {
        let text = redact(&self.0.join("\n"));
        let lines: Vec<&str> = text.lines().collect();
        let first =
            (0..lines.len()).find_map(|at| cmake(&lines[at..]).or_else(|| compiler(lines[at])));
        let linker = || {
            let text = format!("linking failed: {}", link_error(lines.iter().copied())?);
            Some(ToolError { text, place: None })
        };
        ToolError::explain(first.or_else(linker), failure)
    }
}

/// CMake's error that starts in the first of `lines`: `CMake Error at <file>:<line> (<command>):`
/// with its text on the indented lines after it, or `CMake Error: <text>`.
fn cmake(lines: &[&str]) -> Option<ToolError> {
    let said = lines.first()?.strip_prefix("CMake Error")?;
    let place = said.strip_prefix(" at ").and_then(|at| {
        let (file, line) = at
            .split(" (")
            .next()?
            .trim_end_matches(':')
            .rsplit_once(':')?;
        Some(Location {
            line: Some(line.parse().ok()?),
            ..Location::file(file)
        })
    });
    let own = said.strip_prefix(": ").map(str::trim);
    let below = lines[1..]
        .iter()
        .map(|line| line.trim())
        .skip_while(|line| line.is_empty())
        .take_while(|line| !line.is_empty());
    let text = own.map_or_else(|| below.collect::<Vec<_>>().join(" "), str::to_owned);
    Some(ToolError { text, place })
}

/// A compiler's error in one line: `<file>:<line>:<column>: error: <text>` from GCC and Clang, or
/// `<file>(<line>,<column>): error <code>: <text>` from MSVC.
fn compiler(line: &str) -> Option<ToolError> {
    let at = [
        ": error: ",
        ": fatal error: ",
        ": error C",
        ": fatal error C",
    ]
    .iter()
    .filter_map(|mark| line.find(mark))
    .min()?;
    let text = line[at + 2..].trim().to_owned();
    let place = place(line[..at].trim());
    // The compiler that started the linker only says that it failed. The linker says why.
    let of_linker = place.is_none() && text.contains("exit status");
    (!of_linker).then_some(ToolError { text, place })
}

fn place(at: &str) -> Option<Location> {
    let (file, line, column) = match at.strip_suffix(')') {
        Some(at) => {
            let (file, rest) = at.rsplit_once('(')?;
            let (line, column) = rest.split_once(',').unwrap_or((rest, ""));
            (file, line, column)
        }
        None => {
            let (rest, last) = at.rsplit_once(':')?;
            match rest.rsplit_once(':') {
                Some((file, line)) if line.parse::<u32>().is_ok() => (file, line, last),
                _ => (rest, last, ""),
            }
        }
    };
    let file = Location::file(file);
    let line = line.parse().ok()?;
    Some(match column.parse() {
        Ok(column) => file.at(line, column),
        Err(_) => Location {
            line: Some(line),
            ..file
        },
    })
}

#[cfg(test)]
mod tests;
