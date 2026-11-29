//! Whether a run's children must run under fast-gate's memory guard: each target's process tree
//! in a systemd user slice of its own, swap off, its memory read from the slice's cgroup.
//!
//! The guard is required by default, so a build never runs unguarded by accident. A machine with
//! no user systemd, such as a CI container, turns it off by name and gets a warning in the output.

use fast_gate_diag::{Diagnostic, codes::run as code};

/// The variable that sets the guard: `required`, the default, or `off`.
pub const GUARD_ENV: &str = "FASTGATE_GUARD";

/// The guard's setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guard {
    /// Every child runs in the target's slice; a run that cannot start one stops before any target.
    Required,
    /// Children run in fast-gate's own process group, with no memory guard and no measured peak.
    Off,
}

impl Guard {
    /// The setting from the variable's value; unset or empty is `required`.
    pub fn parse(value: Option<&str>) -> fast_gate_diag::Result<Self> {
        match value.map(str::trim) {
            None | Some("" | "required") => Ok(Self::Required),
            Some("off") => Ok(Self::Off),
            Some(other) => Err(Box::new(Diagnostic::error(
                &code::BAD_GUARD,
                format!("{GUARD_ENV}={other:?}: it takes `required` or `off`"),
            ))),
        }
    }
}

/// The error of a required guard that cannot start, with what was checked.
pub fn unavailable(why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::NO_GUARD,
        format!(
            "the memory guard cannot start: {why}; no target ran. Set {GUARD_ENV}=off only on a machine with no user systemd, such as CI"
        ),
    ))
}

/// The warning a run with the guard off carries.
pub fn off_warning() -> Diagnostic {
    Diagnostic::warning(
        &code::NO_GUARD,
        format!(
            "{GUARD_ENV}=off: children run with no memory guard, and no peak memory is measured"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guard_is_required_unless_turned_off_by_name() {
        assert_eq!(Guard::parse(None).ok(), Some(Guard::Required));
        assert_eq!(Guard::parse(Some("")).ok(), Some(Guard::Required));
        assert_eq!(Guard::parse(Some("off")).ok(), Some(Guard::Off));
        let bad = Guard::parse(Some("no")).expect_err("an error");
        assert_eq!(bad.code.id, "FG6032");
    }
}
