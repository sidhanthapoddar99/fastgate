//! One test program's own pass: the language-neutral facts its key holds, its working folder
//! digest, and the non-built group files it counts. A language crate finds each fact with its own
//! tools and stores the resulting pass on the run graph.

mod folder;
mod key;
mod reads;

pub use folder::{Files, files, folder};
pub use key::{Facts, Key};
pub use reads::DataReads;

/// A SHA-256 digest.
pub type Hash = [u8; 32];

/// Gives the digest of a file's bytes, `None` when it cannot be read.
pub type Hasher<'a> = &'a dyn Fn(&std::path::Path) -> Option<Hash>;

/// Whether a run may answer a program from its kept pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Every program runs, as with `--no-reuse` or a sampled target.
    Off,
    /// Every program runs, and the run says which ones would have kept their pass.
    Shadow,
    /// A kept pass answers, except for a verification sample drawn by the caller.
    On,
}

/// What a run does with one program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// No pass is kept under its key, or reuse is off: it runs.
    Run,
    /// Its kept pass answers.
    Kept,
    /// A pass is kept, and it runs to verify it: a sample, or a shadow run.
    Check,
}

/// Whether a program's result may be stored as a pass: only a first-attempt pass whose facts held
/// unchanged while it ran.
pub fn storable(first: bool, passed: bool, before: &Facts, after: &Facts) -> bool {
    first && passed && before == after
}

#[cfg(test)]
mod tests;
