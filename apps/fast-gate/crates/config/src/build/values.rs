//! Value checks that need no other key, shared by each layer's own check and the resolve of the
//! merged config, so a value an override would hide is refused in its own layer with the same
//! fault.

use crate::de::Sourced;
use fast_gate_diag::{Diagnostic, codes};

/// A command with no program: an empty list, or an empty first word.
pub fn command_fault(argv: &Sourced<Vec<String>>) -> Option<Diagnostic> {
    (argv.value.is_empty() || argv.value[0].is_empty()).then(|| {
        argv.diagnostic(
            &codes::config::BAD_VALUE,
            "the command is empty; give the program and its arguments",
        )
    })
}

/// An `owns` that lists no glob.
pub fn owns_fault<T>(owns: &Sourced<Vec<T>>) -> Option<Diagnostic> {
    owns.value.is_empty().then(|| {
        owns.diagnostic(
            &codes::config::BAD_VALUE,
            "is empty; leave `owns` out, or give it at least one glob",
        )
    })
}
