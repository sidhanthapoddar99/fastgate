//! Value checks that need no other key, shared by each layer's own check and the resolve of the
//! merged config, so a value an override would hide is refused in its own layer with the same
//! fault.

use crate::config::de::Sourced;
use fastgate_diag::{Diagnostic, codes};

/// A command with no program: an empty list, or an empty first word.
pub(super) fn command_fault(argv: &Sourced<Vec<String>>) -> Option<Diagnostic> {
    (argv.value.is_empty() || argv.value[0].is_empty()).then(|| {
        argv.diagnostic(
            &codes::config::BAD_VALUE,
            "the command is empty; give the program and its arguments",
        )
    })
}

/// A file-grained command needs a literal file argument after the program.
pub(super) fn file_command_fault(argv: &Sourced<Vec<String>>) -> Option<Diagnostic> {
    command_fault(argv).or_else(|| {
        (argv.value[0] == "{file}" || !argv.value[1..].iter().any(|word| word == "{file}")).then(
            || {
                argv.diagnostic(
                    &codes::config::BAD_VALUE,
                    "give the program followed by a separate `{file}` argument",
                )
            },
        )
    })
}

pub(super) fn file_matcher(files: &[String]) -> Result<globset::GlobSet, String> {
    if files.is_empty() {
        return Err("give at least one project-relative file glob".into());
    }
    let mut builder = globset::GlobSetBuilder::new();
    for glob in files {
        builder.add(crate::select::matcher::project_glob(glob)?);
    }
    builder.build().map_err(|why| why.to_string())
}

/// An `owns` that lists no glob.
pub(super) fn owns_fault<T>(owns: &Sourced<Vec<T>>) -> Option<Diagnostic> {
    owns.value.is_empty().then(|| {
        owns.diagnostic(
            &codes::config::BAD_VALUE,
            "is empty; leave `owns` out, or give it at least one glob",
        )
    })
}
