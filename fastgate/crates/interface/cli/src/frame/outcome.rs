//! What a command's `run` returns, and how the frame reports its exit.

use fastgate_diag::{Diagnostic, ExitClass, Severity, codes::cli as code};
use serde::Serialize;
use serde_json::{Map, Value};

/// The exit a command that ran can claim beyond its diagnostics. A crash is not here: only the
/// frame's panic handling exits 70.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Exit {
    #[default]
    Passed,
    /// A check ran and failed.
    Failed,
    /// The command line or a config file is wrong.
    Usage,
    /// A check could not run or could not be judged.
    CouldNotRun,
    /// The foreground user interrupted the command.
    Interrupted,
    /// The status of the child run by a pass-through wrapper.
    Child(u8),
    /// The signal of the child run by a pass-through wrapper.
    Signal(i32),
}

impl Exit {
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Passed => 0,
            Self::Failed => ExitClass::Failed.code(),
            Self::Usage => ExitClass::Usage.code(),
            Self::CouldNotRun => ExitClass::CouldNotRun.code(),
            Self::Interrupted => 130,
            Self::Child(status) => status,
            Self::Signal(signal) => (128 + signal) as u8,
        }
    }
}

/// What a command produced. The frame prints `text` for a person, or `fields` inside the JSON
/// document, and the diagnostics on stderr or inside the document.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    exit: Exit,
    output: Output,
    fields: Map<String, Value>,
    /// Fields JSON cannot hold. They count only when a JSON document is printed.
    field_errors: Vec<Diagnostic>,
    diagnostics: Vec<Diagnostic>,
    next: Vec<String>,
    pub(super) evidence: Option<super::worker::JobEvidence>,
    pub(super) timings: Option<crate::runview::record::Pending>,
}

#[derive(Debug)]
enum Output {
    Text(String),
    Supervised(super::emit::Printed),
}

impl Default for Output {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

/// Keys the frame writes in every document, so a command field may not take them.
pub(super) const ENVELOPE_KEYS: [&str; 6] = [
    "schema_version",
    "command",
    "ok",
    "exit_code",
    "diagnostics",
    "next",
];

impl Outcome {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The text a person reads on stdout.
    pub(crate) fn text(mut self, text: impl Into<String>) -> Self {
        self.output = Output::Text(text.into());
        self
    }

    /// A worker's final frame, kept private until its lease confirmed how it ended.
    pub(crate) fn supervised(printed: super::emit::Printed) -> Self {
        Self {
            output: Output::Supervised(printed),
            ..Self::default()
        }
    }

    pub(crate) fn supervised_output(&mut self) -> Option<&mut super::emit::Printed> {
        match &mut self.output {
            Output::Supervised(printed) => Some(printed),
            Output::Text(_) => None,
        }
    }

    pub(super) fn into_output<T>(
        self,
        render: impl FnOnce(&Self) -> T,
        relay: impl FnOnce(super::emit::Printed) -> T,
    ) -> T {
        match self.output {
            Output::Supervised(printed) => relay(printed),
            Output::Text(_) => render(&self),
        }
    }

    pub(crate) fn job_evidence(mut self, evidence: Option<super::worker::JobEvidence>) -> Self {
        self.evidence = evidence;
        self
    }

    pub(crate) fn job_timings(mut self, timings: crate::runview::record::Pending) -> Self {
        self.timings = Some(timings);
        self
    }

    /// One field of the JSON document. A value that cannot be serialized, or a key the envelope
    /// owns, becomes an internal error instead of a document that lies.
    pub(crate) fn field(mut self, key: &str, value: impl Serialize) -> Self {
        if ENVELOPE_KEYS.contains(&key) {
            return self.diagnostic(Diagnostic::error(
                &code::INTERNAL,
                format!("a command set the envelope key `{key}`"),
            ));
        }
        match serde_json::to_value(value) {
            Ok(v) => {
                self.fields.insert(key.to_owned(), v);
                self
            }
            Err(e) => {
                self.field_errors.push(Diagnostic::error(
                    &code::NOT_JSON,
                    format!("the field `{key}` cannot be written as JSON: {e}"),
                ));
                self
            }
        }
    }

    pub(crate) fn diagnostic(mut self, d: Diagnostic) -> Self {
        if !(d.severity == Severity::Warning && self.diagnostics.contains(&d)) {
            self.diagnostics.push(d);
        }
        self
    }

    pub(crate) fn diagnostics(self, ds: impl IntoIterator<Item = Diagnostic>) -> Self {
        ds.into_iter().fold(self, Self::diagnostic)
    }

    /// A command that usually follows this one.
    pub(crate) fn next(mut self, command: impl Into<String>) -> Self {
        self.next.push(command.into());
        self
    }

    /// Suggests no command, as the report of targets that ran side by side does.
    pub(crate) fn no_next(mut self) -> Self {
        self.next.clear();
        self
    }

    /// An exit the diagnostics alone do not give, such as [`Exit::Failed`] when a check ran and
    /// failed.
    pub(crate) fn exit(mut self, exit: Exit) -> Self {
        self.exit = exit;
        self
    }

    pub(crate) fn is_child(&self) -> bool {
        matches!(self.exit, Exit::Child(_) | Exit::Signal(_))
    }

    pub(crate) fn signal(&self, json: bool) -> Option<i32> {
        match self.exit {
            Exit::Signal(signal) if !json && !has_error(&self.all_diagnostics(false)) => {
                Some(signal)
            }
            _ => None,
        }
    }

    /// The diagnostics a reader sees: the command's own, and under JSON the fields JSON cannot hold.
    pub(crate) fn all_diagnostics(&self, json: bool) -> Vec<Diagnostic> {
        let mut all = self.diagnostics.clone();
        if json {
            all.extend(self.field_errors.iter().cloned());
        }
        if self.exit != Exit::Passed && !self.is_child() && !has_error(&all) {
            all.push(unexplained());
        }
        all
    }

    /// A foreground interrupt retains its shell status. Otherwise the worse exit wins. A relayed
    /// worker report exits exactly as it was printed, because the frame prints it unchanged.
    pub(crate) fn exit_code(&self, json: bool) -> u8 {
        if let Output::Supervised(printed) = &self.output {
            return printed.exit;
        }
        if self.exit == Exit::Interrupted {
            return self.exit.code();
        }
        if self.is_child() {
            let error = fastgate_diag::exit_code(&self.all_diagnostics(json));
            return if error == 0 {
                self.exit.code()
            } else {
                clamp(error)
            };
        }
        clamp(
            self.exit
                .code()
                .max(fastgate_diag::exit_code(&self.all_diagnostics(json))),
        )
    }

    pub(crate) fn parts(&self) -> (&str, &Map<String, Value>, &[String]) {
        let text = match &self.output {
            Output::Text(text) => text,
            Output::Supervised(_) => "",
        };
        (text, &self.fields, &self.next)
    }
}

/// The diagnostics that stopped a command. `?` turns a [`Diagnostic`] into one.
#[derive(Debug)]
pub(crate) struct Failure(pub Vec<Diagnostic>);

impl From<Diagnostic> for Failure {
    fn from(d: Diagnostic) -> Self {
        Self(vec![d])
    }
}

impl From<Box<Diagnostic>> for Failure {
    fn from(d: Box<Diagnostic>) -> Self {
        Self(vec![*d])
    }
}

impl From<Vec<Diagnostic>> for Failure {
    fn from(ds: Vec<Diagnostic>) -> Self {
        Self(ds)
    }
}

impl Failure {
    /// The diagnostics to print. A failure that holds no error is a bug in the command, and a
    /// command that stopped without saying why proved nothing, so the frame adds `FG1999`.
    pub(crate) fn diagnostics(&self) -> Vec<Diagnostic> {
        let mut all = self.0.clone();
        if !has_error(&all) {
            all.push(unexplained());
        }
        all
    }

    /// The exit code of [`Failure::diagnostics`]: never 0, and never above 3.
    pub(crate) fn exit_code(&self) -> u8 {
        clamp(fastgate_diag::exit_code(&self.diagnostics()))
    }
}

fn has_error(ds: &[Diagnostic]) -> bool {
    ds.iter().any(|d| d.severity == Severity::Error)
}

/// The error the frame adds when a command stopped, or claimed a failing exit, without one.
fn unexplained() -> Diagnostic {
    Diagnostic::error(
        &code::INTERNAL,
        "the command stopped without an error that says why",
    )
}

/// A command's exit, at most 3. Only the frame's panic handling exits 70, so a command that returns
/// the panic code's diagnostic still exits 3, "could not run".
fn clamp(code: u8) -> u8 {
    code.min(ExitClass::CouldNotRun.code())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relayed_worker_report_exits_as_it_was_printed() {
        for exit in [0, 1, 3, 130] {
            let printed = super::super::emit::Printed::new(exit, String::new(), String::new());
            let relayed = Outcome::supervised(printed);
            assert_eq!(relayed.exit_code(true), exit);
            assert_eq!(relayed.exit_code(false), exit);
        }
    }

    #[test]
    fn an_envelope_key_is_refused() {
        let o = Outcome::new().field("ok", true);
        assert_eq!(o.exit_code(true), 3);
    }

    #[test]
    fn the_set_exit_and_the_diagnostics_take_the_worse() {
        static CHECK_FAILED: fastgate_diag::Code = fastgate_diag::Code {
            id: "FG9998",
            exit: ExitClass::Failed,
            title: "t",
            explain: "e",
            next: None,
        };
        let o = Outcome::new()
            .exit(Exit::Failed)
            .diagnostic(Diagnostic::error(&CHECK_FAILED, "a check failed"));
        assert_eq!(o.exit_code(false), 1);
        let o = o.diagnostic(Diagnostic::error(&code::USAGE, "u"));
        assert_eq!(o.exit_code(false), 2);
        let o = Outcome::new()
            .exit(Exit::Failed)
            .diagnostic(Diagnostic::warning(&code::USAGE, "w"));
        assert_eq!(o.exit_code(false), 3, "a warning is no reason: FG1999");
    }

    #[test]
    fn a_failing_exit_with_no_error_gets_fg1999() {
        for exit in [Exit::Failed, Exit::Usage, Exit::CouldNotRun] {
            let o = Outcome::new().exit(exit);
            assert_eq!(o.exit_code(false), 3, "{exit:?}");
            assert_eq!(o.all_diagnostics(true)[0].code.id, "FG1999", "{exit:?}");
        }
        let o = Outcome::new()
            .exit(Exit::Failed)
            .diagnostic(Diagnostic::error(&code::USAGE, "u"));
        assert_eq!(
            o.all_diagnostics(false).len(),
            1,
            "an error is reason enough"
        );
    }

    #[test]
    fn a_command_can_never_exit_70() {
        let crash = || Diagnostic::error(&code::PANIC, "a command claiming a crash");
        assert_eq!(Outcome::new().diagnostic(crash()).exit_code(false), 3);
        assert_eq!(Failure::from(crash()).exit_code(), 3);
    }

    #[test]
    fn a_failure_with_no_error_gets_fg1999_and_exits_3() {
        for f in [
            Failure::from(Diagnostic::warning(&code::USAGE, "w")),
            Failure::from(Vec::new()),
        ] {
            assert_eq!(f.exit_code(), 3);
            assert!(f.diagnostics().iter().any(|d| d.code.id == "FG1999"));
        }
    }
}
