//! The one error type of the tree's values. Every limit and every malformation is its own variant,
//! so a caller can tell a damaged store from a bug in the code that built an answer.

use crate::Digest;
use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A field's length runs past the end of the bytes, or a count cannot fit in them.
    Truncated,
    /// Bytes remain after the last field.
    TrailingBytes,
    /// A node or record starts with a tag this format does not know.
    UnknownTag,
    /// A fixed-size field has the wrong length or a value the format does not allow.
    BadField(&'static str),
    /// A name is empty, over 255 bytes, `.` or `..`, or holds a NUL or a slash.
    BadName,
    /// A root is not one of the known classes, or its tool, lane or step count is invalid.
    BadRoot,
    /// Ask bits that are empty or hold a bit this format does not know.
    BadAsk(u32),
    /// Two names, roots, labels, rows, fields or units that must differ are equal.
    Duplicate(&'static str),
    /// Names, roots, labels or rows that are not in their one order.
    Unsorted(&'static str),
    /// A path deeper than 64 directories.
    TooDeep,
    /// A node whose bytes are over 1 MiB.
    NodeTooLarge(usize),
    /// A plan of more than 100,000 labels.
    TooManyLabels,
    /// A node that its parent names could not be fetched.
    MissingNode(Digest),
    /// Bytes that do not hash to the digest that names them.
    DigestMismatch(Digest),
    /// Bytes that decode but are not the one encoding of their value.
    NonCanonical(&'static str),
    /// An answer lacks what its question asks for, or holds a field the question does not ask for.
    AnswerMismatch { label: String, field: &'static str },
    /// A label the fold must hash has no answer.
    MissingAnswer(String),
    /// A label that is not in the shape.
    NotInShape(String),
    /// A coverage label that the run did not read.
    NotRead(String),
    /// The raw projection needs the absolute path of every root of the shape, and of no other.
    Places(&'static str),
    /// A text value that is empty, too long or holds a NUL.
    BadText(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("a field runs past the end of its bytes"),
            Self::TrailingBytes => f.write_str("bytes remain after the last field"),
            Self::UnknownTag => f.write_str("a node starts with an unknown tag"),
            Self::BadField(what) => write!(f, "the {what} field is malformed"),
            Self::BadName => f.write_str("a name is empty, too long, `.`, `..`, or holds NUL or /"),
            Self::BadRoot => f.write_str("a root is not one of the known classes"),
            Self::BadAsk(bits) => {
                write!(f, "ask bits {bits:#04x} are empty, unknown or incompatible")
            }
            Self::Duplicate(what) => write!(f, "two {what} are equal"),
            Self::Unsorted(what) => write!(f, "the {what} are out of order"),
            Self::TooDeep => f.write_str("a path is deeper than 64 directories"),
            Self::NodeTooLarge(len) => write!(f, "a node of {len} bytes is over 1 MiB"),
            Self::TooManyLabels => f.write_str("the plan holds more than 100,000 labels"),
            Self::MissingNode(d) => write!(f, "node {d} is missing"),
            Self::DigestMismatch(d) => write!(f, "the bytes named {d} hash to another digest"),
            Self::NonCanonical(what) => write!(f, "not the one encoding: {what}"),
            Self::AnswerMismatch { label, field } => {
                write!(
                    f,
                    "the answer for {label} does not fit its question: {field}"
                )
            }
            Self::MissingAnswer(label) => write!(f, "{label} has no answer"),
            Self::NotInShape(label) => write!(f, "{label} is not in the shape"),
            Self::NotRead(label) => write!(f, "coverage names {label}, which the run did not read"),
            Self::Places(what) => write!(f, "the raw projection's root paths: {what}"),
            Self::BadText(what) => write!(f, "the {what} is empty, too long or holds a NUL"),
        }
    }
}

impl std::error::Error for Error {}
