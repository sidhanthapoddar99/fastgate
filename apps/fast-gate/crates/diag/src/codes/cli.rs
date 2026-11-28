//! Codes for the command line itself: `FG1000` to `FG1999`.

use crate::{Code, ExitClass};

pub const USAGE: Code = Code {
    id: "FG1001",
    exit: ExitClass::Usage,
    title: "the command line is wrong",
    explain: "A command, flag or argument is unknown or misused. The message names the closest valid form.",
    next: Some("fast-gate --help"),
};

pub const INTERNAL: Code = Code {
    id: "FG1999",
    exit: ExitClass::CouldNotRun,
    title: "fast-gate hit an internal error",
    explain: "fast-gate reached a state its code does not expect. Nothing it was asked to check is known to pass.",
    next: None,
};

pub const ALL: &[&Code] = &[&USAGE, &INTERNAL];
