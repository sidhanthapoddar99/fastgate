//! One error type for every crate: a stable code, the cause, the location, the next command and the exit class.
//!
//! Every failure a user or an agent can see is a [`Diagnostic`]. Its [`Code`] is registered once in
//! [`codes`], with the exit class, a one-line title and the long form that `fastgate explain` prints,
//! so a code means the same thing everywhere and can be looked up.

pub mod blocked;
pub mod cause;
pub mod codes;
mod cost;
pub mod findings;
mod ignored;
pub mod level;
pub mod room;

/// The result every crate returns. A diagnostic is large and errors are the cold path, so it travels
/// boxed; one alias means every crate answers clippy's `result_large_err` the same way.
pub type Result<T> = std::result::Result<T, Box<Diagnostic>>;

pub use cost::Cost;
pub use ignored::Ignored;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

/// How a failure maps to fastgate's exit codes: 1 failed, 2 bad usage or config, 3 a check could not
/// run, 70 fastgate crashed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExitClass {
    /// A code that can only warn.
    Warning,
    /// A check ran and failed.
    Failed,
    /// The command line or a config file is wrong.
    Usage,
    /// A check could not run, or could not be judged, so nothing is known about it.
    CouldNotRun,
    /// fastgate itself crashed. Only the frame's panic handling uses it; a command never returns it.
    Crashed,
}

impl ExitClass {
    /// The process exit code for this class.
    pub const fn code(self) -> u8 {
        match self {
            Self::Warning => 0,
            Self::Failed => 1,
            Self::Usage => 2,
            Self::CouldNotRun => 3,
            Self::Crashed => 70,
        }
    }
}

/// Whether a diagnostic stops the command or only warns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    Error,
    Warning,
}

/// One registered code. Codes are constants in the [`codes`] modules, one file per area.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Code {
    /// The stable identifier, `FG` and four digits. The first digit names the area.
    pub id: &'static str,
    /// The exit class a command takes when this code is an error.
    pub exit: ExitClass,
    /// One line that names the problem, without the details of one occurrence.
    pub title: &'static str,
    /// The long form `fastgate explain <code>` prints: what it means, why, and how to fix it.
    pub explain: &'static str,
    /// The command to run next when one fits every occurrence, such as `fastgate check`.
    pub next: Option<&'static str>,
}

/// Where a problem sits: a file, and when known the line, the column and the config key.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Location {
    pub file: PathBuf,
    pub line: Option<u32>,
    pub column: Option<u32>,
    /// The dotted config key, such as `target.platform-api.reaches`.
    pub key: Option<String>,
}

impl Location {
    pub fn file(file: impl Into<PathBuf>) -> Self {
        Self {
            file: file.into(),
            line: None,
            column: None,
            key: None,
        }
    }

    pub fn at(mut self, line: u32, column: u32) -> Self {
        self.line = Some(line);
        self.column = Some(column);
        self
    }

    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }
}

/// One occurrence of a problem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub code: &'static Code,
    pub severity: Severity,
    /// One line about this occurrence, such as "unknown key `ownz` in target `vector`".
    pub cause: String,
    pub location: Option<Location>,
    /// The next command for this occurrence. When absent, the code's own `next` applies.
    pub next: Option<String>,
    /// Extra lines, each one fact, such as the allowed values.
    pub notes: Vec<String>,
    /// The words of the tool that failed, such as a compiler's first error, where `cause` puts
    /// them in a sentence of fastgate's own. One fault has the same words in every run.
    pub tool_error: Option<String>,
    /// How many milliseconds the run waited in all for what the warning names. Two processes of a
    /// run can tell of the same wait, and the later one knows the longer time.
    pub waited_ms: Option<u64>,
    /// What makes a warning the same one in the next run. Boxed, because most diagnostics have none.
    pub followed: Option<Box<Followed>>,
}

/// What a warning says to the list that follows it from run to run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Followed {
    /// The check that it holds for until that check runs again. `None` when the next run says it
    /// again or not.
    pub check: Option<String>,
    /// What it is about: a package, a file or a setting. The same in every run, so never a number,
    /// a date, or a path of one computer.
    pub about: Option<String>,
    /// How much it costs, when that was measured.
    pub cost: Option<Cost>,
}

impl Diagnostic {
    /// An error with this code and cause.
    pub fn error(code: &'static Code, cause: impl Into<String>) -> Self {
        Self {
            code,
            severity: Severity::Error,
            cause: cause.into(),
            location: None,
            next: None,
            notes: Vec::new(),
            tool_error: None,
            waited_ms: None,
            followed: None,
        }
    }

    /// A warning with this code and cause. A warning never changes the exit code.
    pub fn warning(code: &'static Code, cause: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            ..Self::error(code, cause)
        }
    }

    /// An error for a filesystem step that failed: "`path` could not be `verb`: `error`", such as
    /// "/x could not be read: denied". It carries no location; add one with [`Diagnostic::at`].
    pub fn io(
        code: &'static Code,
        path: &std::path::Path,
        verb: &str,
        error: &impl fmt::Display,
    ) -> Self {
        Self::error(
            code,
            format!("{} could not be {verb}: {error}", path.display()),
        )
    }

    /// This diagnostic boxed, as [`Result`] carries it.
    pub fn boxed(self) -> Box<Self> {
        Box::new(self)
    }

    pub fn at(mut self, location: Location) -> Self {
        self.location = Some(location);
        self
    }

    pub fn next(mut self, command: impl Into<String>) -> Self {
        self.next = Some(command.into());
        self
    }

    /// The next command is the one the cause itself tells to run, as in "Run `uv sync`".
    pub fn next_from_cause(self) -> Self {
        let told = self.cause.rsplit_once("Run `");
        let told = told.and_then(|(_, rest)| Some(rest.split_once('`')?.0.to_owned()));
        match told {
            Some(command) => self.next(command),
            None => self,
        }
    }

    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// It holds for this check until the check runs again.
    pub fn of_check(mut self, name: impl Into<String>) -> Self {
        self.followed.get_or_insert_default().check = Some(name.into());
        self
    }

    /// Names what it is about, in words that stay the same in every run.
    pub fn about(mut self, what: impl Into<String>) -> Self {
        self.followed.get_or_insert_default().about = Some(what.into());
        self
    }

    pub fn costs(mut self, cost: Cost) -> Self {
        self.followed.get_or_insert_default().cost = Some(cost);
        self
    }

    /// What it is about: what its maker named, else the setting that it sits at.
    pub fn subject(&self) -> Option<&str> {
        let key = || self.location.as_ref()?.key.as_deref();
        let about = self.followed.as_ref().and_then(|of| of.about.as_deref());
        about.or_else(key)
    }

    /// The next command: this occurrence's, else the code's.
    pub fn next_command(&self) -> Option<&str> {
        self.next.as_deref().or(self.code.next)
    }

    /// The exit code a command takes for this diagnostic, or 0 for a warning.
    pub fn exit_code(&self) -> u8 {
        match self.severity {
            // An error carrying a warning-only code is an internal inconsistency.
            Severity::Error if self.code.exit == ExitClass::Warning => {
                ExitClass::CouldNotRun.code()
            }
            Severity::Error => self.code.exit.code(),
            Severity::Warning => 0,
        }
    }
}

/// A plain one-line form for logs and tests. The command line renders the full form.
impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{kind}[{}]: {}", self.code.id, self.cause)?;
        if let Some(loc) = &self.location {
            write!(f, " ({}", loc.file.display())?;
            if let Some(line) = loc.line {
                write!(f, ":{line}")?;
                if let Some(column) = loc.column {
                    write!(f, ":{column}")?;
                }
            }
            write!(f, ")")?;
        }
        Ok(())
    }
}

impl std::error::Error for Diagnostic {}

/// The worst exit code among these diagnostics, or 0 when there are only warnings.
pub fn exit_code(diagnostics: &[Diagnostic]) -> u8 {
    diagnostics
        .iter()
        .map(Diagnostic::exit_code)
        .max()
        .unwrap_or(0)
}

/// Report attached to a target when the Rust stale-build guard found untrusted fresh units and
/// forced Cargo to compile them again. Names at most 20 files and 20 units, with totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct StaleBuildGuard {
    /// Up to 20 input files (or reasons) that made fresh units untrusted.
    pub files: Vec<String>,
    /// Total number of distinct input files (or reasons) that triggered rebuilds.
    pub total_files: usize,
    /// Up to 20 Cargo units whose fingerprint hash files were emptied.
    pub units: Vec<String>,
    /// Total number of Cargo units whose fingerprint hash files were emptied.
    pub total_units: usize,
    /// True when the guard emptied untrusted units and ran Cargo once more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retried: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_slow_pass_explains_itself_as_a_warning_but_no_error_can_exit_zero() {
        let code = &codes::run::OVER_BUDGET;
        assert_eq!(code.exit.code(), 0);
        assert_eq!(Diagnostic::error(code, "wrong severity").exit_code(), 3);
    }

    #[test]
    fn worst_error_wins_and_warnings_do_not_count() {
        let warn = Diagnostic::warning(&codes::cli::INTERNAL, "w");
        assert_eq!(exit_code(std::slice::from_ref(&warn)), 0);
        let usage = Diagnostic::error(&codes::cli::USAGE, "u");
        let not_run = Diagnostic::error(&codes::cli::INTERNAL, "n");
        assert_eq!(exit_code(&[warn, usage, not_run]), 3);
    }

    #[test]
    fn display_names_code_and_location() {
        let at = Location::file(".fastgate/boundaries/api.yaml").at(3, 7);
        let d = Diagnostic::error(&codes::cli::USAGE, "bad flag").at(at.key("api.unit"));
        assert_eq!(
            d.to_string(),
            "error[FG1001]: bad flag (.fastgate/boundaries/api.yaml:3:7)"
        );
    }

    #[test]
    fn a_warning_is_about_what_it_names_or_about_its_setting() {
        let plain = Diagnostic::warning(&codes::cli::USAGE, "odd");
        assert_eq!(plain.subject(), None);
        let set = plain.at(Location::file("/a/b.yaml").key("checks.limit"));
        assert_eq!(set.subject(), Some("checks.limit"));
        assert_eq!(set.about("a.py").subject(), Some("a.py"));
    }

    #[test]
    fn an_io_error_names_the_path_the_step_and_the_reason() {
        let e = std::io::Error::other("denied");
        let d = Diagnostic::io(&codes::home::HOME_IO, Path::new("/x/y"), "read", &e).boxed();
        assert_eq!(d.cause, "/x/y could not be read: denied");
        assert_eq!(d.severity, Severity::Error);
        assert_eq!(d.location, None);
    }
}
