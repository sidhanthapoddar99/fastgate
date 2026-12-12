//! The compiler's own words for why a build failed. Without them every failed build of a target
//! reads the same, whatever is wrong with the code.

use fastgate_diag::{Diagnostic, Location};
use serde_json::Value;

/// One error the compiler reported.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::runner) struct CompileError {
    /// Its first line, such as ``error[E0308]: mismatched types (expected `u32`, found `&str`)``.
    text: String,
    place: Option<Location>,
}

impl CompileError {
    /// The error in one of Cargo's JSON messages, or `None` for a warning and for any other message.
    pub(in crate::runner) fn read(message: &Value) -> Option<Self> {
        let said = &message["message"];
        if message["reason"] != "compiler-message" || said["level"] != "error" {
            return None;
        }
        let first = |text: &Value| {
            let line = text
                .as_str()?
                .lines()
                .find(|line| !line.trim().is_empty())?;
            Some(line.trim().to_owned())
        };
        let mut text = first(&said["rendered"])
            .or_else(|| first(&said["message"]))
            .unwrap_or_default();
        let span = said["spans"]
            .as_array()
            .and_then(|spans| spans.iter().find(|span| span["is_primary"] == true));
        if let Some(label) = span.and_then(|span| first(&span["label"])) {
            text.push_str(&format!(" ({label})"));
        }
        let place = span.and_then(|span| {
            let number = |key: &str| u32::try_from(span[key].as_u64()?).ok();
            let file = Location::file(span["file_name"].as_str()?);
            Some(file.at(number("line_start")?, number("column_start")?))
        });
        Some(Self { text, place })
    }

    /// The first error in what Cargo printed for a person: the compiler's, or Cargo's own when a
    /// build failed outside the compiler, such as in a build script.
    pub(in crate::runner) fn printed(stderr: &[u8]) -> Option<Self> {
        let stderr = String::from_utf8_lossy(stderr);
        let mut lines = stderr.lines().map(str::trim);
        let first = lines.find(|line| line.starts_with("error"))?;
        let excerpt: Vec<&str> = lines.take_while(|line| !line.is_empty()).collect();
        // The compiler marks the place with `^^^` and says there what is wrong with it.
        let label = excerpt
            .iter()
            .filter(|line| line.starts_with('|'))
            .find_map(|line| Some(line.rsplit_once('^')?.1.trim()))
            .filter(|label| !label.is_empty());
        Some(Self {
            text: label.map_or_else(|| first.to_owned(), |label| format!("{first} ({label})")),
            place: excerpt.iter().find_map(|line| printed_place(line)),
        })
    }

    /// `failure` with this error as its reason and its place.
    pub(in crate::runner) fn explain(error: Option<Self>, mut failure: Diagnostic) -> Diagnostic {
        let Some(error) = error.filter(|error| !error.text.is_empty()) else {
            return failure;
        };
        failure.cause.push_str(": ");
        failure.cause.push_str(&error.text);
        failure.location = error.place;
        failure
    }
}

/// The place in a ` --> file:line:column` line.
fn printed_place(line: &str) -> Option<Location> {
    let (rest, column) = line.strip_prefix("--> ")?.rsplit_once(':')?;
    let (file, line) = rest.rsplit_once(':')?;
    Some(Location::file(file).at(line.parse().ok()?, column.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::codes::run::TARGET_FAILED;
    use serde_json::json;

    #[test]
    fn a_failed_build_says_the_compilers_error_and_its_place() {
        let message = json!({"reason": "compiler-message", "message": {
            "level": "error",
            "message": "mismatched types",
            "rendered": "error[E0308]: mismatched types\n --> src/lib.rs:1:20\n",
            "spans": [
                {"is_primary": false, "file_name": "src/b.rs", "line_start": 9, "column_start": 9},
                {"is_primary": true, "file_name": "src/lib.rs", "line_start": 1,
                 "column_start": 20, "label": "expected `u32`, found `&str`"},
            ],
        }});
        let error = CompileError::read(&message);
        let said = CompileError::explain(error, Diagnostic::error(&TARGET_FAILED, "no build"));
        assert_eq!(
            said.cause,
            "no build: error[E0308]: mismatched types (expected `u32`, found `&str`)"
        );
        assert_eq!(said.location, Some(Location::file("src/lib.rs").at(1, 20)));
    }

    #[test]
    fn a_warning_is_no_error_and_a_failed_build_script_is_cargos() {
        let warning = json!({"reason": "compiler-message", "message": {"level": "warning"}});
        assert_eq!(CompileError::read(&warning), None);
        let stderr = b"   Compiling a v0.0.0\nerror: failed to run custom build command for `a`\n";
        let error = CompileError::printed(stderr).expect("an error");
        assert_eq!(
            error.text,
            "error: failed to run custom build command for `a`"
        );
        assert_eq!(CompileError::printed(b"warning: unused\n"), None);
    }

    #[test]
    fn a_printed_error_reads_as_the_same_one_in_cargos_messages() {
        let stderr = "   Compiling a v0.0.0 (/w/a)\nerror[E0308]: mismatched types\n \
                      --> a/src/lib.rs:1:21\n  |\n1 | pub fn a() -> u32 { \"no\" }\n  \
                      |               ---   ^^^^ expected `u32`, found `&str`\n  \
                      |               |\n\nerror: could not compile `a`\n";
        let error = CompileError::printed(stderr.as_bytes()).expect("an error");
        assert_eq!(
            error,
            CompileError {
                text: "error[E0308]: mismatched types (expected `u32`, found `&str`)".into(),
                place: Some(Location::file("a/src/lib.rs").at(1, 21)),
            }
        );
    }
}
