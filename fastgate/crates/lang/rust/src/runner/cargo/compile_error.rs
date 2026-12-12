//! Why a build failed, in the words of the tool that failed: the compiler, the linker or a
//! package's build script. Cargo hands the same text over as JSON or prints it, so both are read
//! by one reader, and one fault reads the same whichever way its target was built.

use fastgate_diag::Location;
use fastgate_run::judge::tool_error::{ToolError, link_error};
use serde_json::Value;

const SCRIPT_FAILED: &str = "error: failed to run custom build command for `";

/// The error in one of Cargo's JSON messages, or `None` for a warning and for any other message.
pub(in crate::runner) fn read(
    message: &Value,
    redact: &dyn Fn(&str) -> String,
) -> Option<ToolError> {
    let said = &message["message"];
    if message["reason"] != "compiler-message" || said["level"] != "error" {
        return None;
    }
    let text = said["rendered"]
        .as_str()
        .or_else(|| said["message"].as_str())
        .unwrap_or_default();
    let text = redact(text);
    let package = message["package_id"].as_str().map(package_name);
    Some(first(&text, package).unwrap_or_else(|| ToolError {
        text: text.lines().next().unwrap_or_default().trim().to_owned(),
        place: None,
    }))
}

/// The first error in what Cargo printed for a person.
pub(in crate::runner) fn printed(
    stderr: &[u8],
    redact: &dyn Fn(&str) -> String,
) -> Option<ToolError> {
    let stderr = redact(&String::from_utf8_lossy(stderr));
    let package = stderr
        .split_once("error: could not compile `")
        .and_then(|(_, rest)| Some(rest.split_once('`')?.0));
    first(&stderr, package)
}

/// The name in a package ID such as `path+file:///w/a#0.1.0` or `registry+…#name@1.0.0`.
fn package_name(id: &str) -> &str {
    let (source, rest) = id.split_once('#').unwrap_or((id, ""));
    match rest.split_once('@') {
        Some((name, _)) => name,
        None => source.rsplit('/').next().unwrap_or(source),
    }
}

/// Whether a line of Cargo's output starts an error. What a build script printed is indented.
fn starts(line: &str) -> bool {
    line.starts_with("error:") || line.starts_with("error[")
}

fn first(text: &str, package: Option<&str>) -> Option<ToolError> {
    let mut lines = text.lines().skip_while(|line| !starts(line));
    let error = lines.next()?.trim();
    let rest: Vec<&str> = lines
        .take_while(|line| !starts(line) && !line.starts_with("warning"))
        .collect();
    Some(if error.starts_with("error: linking with ") {
        let text = match (link_error(rest.iter().copied()), package) {
            (Some(why), _) => format!("error: linking failed: {why}"),
            // Nothing says what is wrong, so the package keeps two such faults apart.
            (None, Some(package)) => format!("{error} (package `{package}`)"),
            (None, None) => error.to_owned(),
        };
        ToolError { text, place: None }
    } else if let Some(script) = error.strip_prefix(SCRIPT_FAILED) {
        build_script(script, &rest)
    } else {
        compiler(error, &rest)
    })
}

/// The compiler's message, which can take several lines, what it says at the place it marks with
/// `^^^`, and that place.
fn compiler(error: &str, rest: &[&str]) -> ToolError {
    let shown: Vec<&str> = rest
        .iter()
        .map(|line| line.trim())
        .take_while(|line| !line.is_empty())
        .collect();
    let mut text = error.to_owned();
    for line in shown
        .iter()
        .take_while(|line| !line.starts_with("-->") && !line.starts_with(['|', '=']))
    {
        text.push(' ');
        text.push_str(line);
    }
    // After the mark stands its label, or the mark of another place.
    let label = shown
        .iter()
        .filter(|line| line.starts_with('|'))
        .find_map(|line| Some(line.rsplit_once('^')?.1.trim()))
        .filter(|label| !label.is_empty() && !label.starts_with('-'));
    if let Some(label) = label {
        text.push_str(&format!(" ({label})"));
    }
    let place = shown
        .iter()
        .find_map(|line| place(line.strip_prefix("--> ")?));
    ToolError { text, place }
}

/// Why a package's build script failed: what it panicked with, or the last line it printed.
/// `script` starts with the package's name, and its version and folder follow.
fn build_script(script: &str, rest: &[&str]) -> ToolError {
    let name = script.split([' ', '`']).next().unwrap_or(script);
    let said: Vec<&str> = rest
        .iter()
        .map(|line| line.trim())
        .skip_while(|line| *line != "--- stderr")
        .skip(1)
        .filter(|line| !line.is_empty() && !line.starts_with("note: run with `RUST_BACKTRACE"))
        .collect();
    let panic = said.iter().enumerate().find_map(|(at, line)| {
        let place = place(line.split_once("panicked at ")?.1.strip_suffix(':')?);
        Some((said.get(at + 1)?, place))
    });
    let (why, place) = match panic {
        Some((why, place)) => (Some(why), place),
        None => (said.last(), None),
    };
    let mut text = format!("{SCRIPT_FAILED}{name}`");
    if let Some(why) = why {
        text.push_str(": ");
        text.push_str(why);
    }
    ToolError { text, place }
}

/// The place in `file:line:column`.
fn place(text: &str) -> Option<Location> {
    let (rest, column) = text.rsplit_once(':')?;
    let (file, line) = rest.rsplit_once(':')?;
    Some(Location::file(file).at(line.parse().ok()?, column.parse().ok()?))
}

#[cfg(test)]
mod tests;
