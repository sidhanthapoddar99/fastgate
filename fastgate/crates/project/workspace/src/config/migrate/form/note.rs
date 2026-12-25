//! What a person should know about the move: each old setting that has no line of its own in the
//! new files, with its place and its text.

use serde::Serialize;
use std::path::PathBuf;

/// What is left to do about an old setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NoteKind {
    /// The new files do not hold it. Somebody has to write it.
    ByHand,
    /// The new files switch off a check that the old config did not have.
    SwitchedOff,
    /// It is carried over, and works a little differently.
    Changed,
    /// It is gone, and nothing takes its place, because nothing needs it.
    Dropped,
    /// A comment whose setting went.
    Comment,
}

/// One old setting that is not carried over as it stood.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Note {
    pub kind: NoteKind,
    /// The old file, or the new one that switches a check off, from the project's main folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// The old text.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub old: String,
    /// What to do, or what took its place.
    pub text: String,
}
