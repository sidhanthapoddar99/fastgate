//! Why a walk gives a run no record. Every refusal leaves the run's verdict as it is and stores no
//! pass, so the unit runs again next time.

use fastgate_answer::Refused;
use std::fmt;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The run supplied no question about the tree.
    NoQuestions,
    /// The post-retirement walk could not read this boot's clock.
    WalkClock(Refused),
    /// The supplied run start is not earlier than this walk on the same boot.
    InvalidRunStart,
    /// A root that is not a canonical directory: absolute, plain names only, and no link.
    Root { path: PathBuf, why: String },
    /// Two roots of the walk sit at one path, so a label could not say which one it is under.
    SharedRoot { path: PathBuf },
    /// A tool or artifact class was configured at two locations.
    DuplicateRoot { class: String },
    /// The log was recorded for another checkout than the one the walk places paths under.
    OtherCheckout { log: PathBuf },
    /// A name fastgate never opens lies on the way, so the run gets no record.
    Forbidden { path: PathBuf },
    /// A resolved label or answer contains a guarded private value.
    PrivateValue,
    /// The live tree gave no answer at `path`.
    NoAnswer { path: PathBuf, why: Refused },
    /// A path in the `/proc` file system, whose objects have no stamps and describe processes,
    /// not files.
    Proc { path: PathBuf },
    /// The walk did not give the call the outcome the recorder logged.
    Mismatch {
        order: u64,
        call: &'static str,
        path: PathBuf,
        logged: String,
        walked: String,
    },
    /// The call failed with an error the tree does not decide.
    Undecided {
        order: u64,
        call: &'static str,
        path: PathBuf,
        errno: String,
    },
    /// The call asked what no answer holds: extended attributes or a file system's figures.
    Unanswered {
        order: u64,
        call: &'static str,
        path: PathBuf,
    },
    /// The kernel named another object for the descriptor the open returned than the walk found.
    KernelName {
        order: u64,
        call: &'static str,
        path: PathBuf,
        kernel: String,
    },
    /// The run changed a name it did not make, outside the roots of its artifacts.
    Changed {
        order: u64,
        call: &'static str,
        path: PathBuf,
    },
    /// An object changed while the walk read it.
    Moved { path: PathBuf },
    /// The interpreter of an executed file could not be told from its header.
    Interpreter { path: PathBuf, why: String },
    /// The questions pass a limit of the tree, or a name the tree cannot hold.
    Tree(fastgate_tree::Error),
    /// A label of the shape that the walk never saw.
    Unobserved { label: String },
    /// An answer lacks a field its question asks for, such as a file's content digest.
    Unanswerable { label: String, field: &'static str },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoQuestions => f.write_str("the run supplied no question about the tree"),
            Self::WalkClock(why) => write!(f, "could not date the walk: {why}"),
            Self::InvalidRunStart => {
                f.write_str("the run start must precede the walk on this boot")
            }
            Self::Root { path, why } => {
                write!(f, "root {} is not canonical: {why}", path.display())
            }
            Self::SharedRoot { path } => write!(f, "two roots sit at {}", path.display()),
            Self::DuplicateRoot { class } => write!(f, "root class {class} was configured twice"),
            Self::OtherCheckout { log } => {
                write!(f, "the log was recorded for {}", log.display())
            }
            Self::Forbidden { path } => {
                write!(f, "{} names a file fastgate never opens", path.display())
            }
            Self::PrivateValue => f.write_str("the walk saw a private value"),
            Self::NoAnswer { path, why } => write!(f, "no answer at {}: {why}", path.display()),
            Self::Proc { path } => write!(f, "{} is in /proc", path.display()),
            Self::Mismatch {
                order,
                call,
                path,
                logged,
                walked,
            } => write!(
                f,
                "call {order} ({call} {}) logged {logged}, but the walk found {walked}",
                path.display()
            ),
            Self::Undecided {
                order,
                call,
                path,
                errno,
            } => write!(
                f,
                "call {order} ({call} {}) failed with {errno}, which the tree does not decide",
                path.display()
            ),
            Self::Unanswered { order, call, path } => write!(
                f,
                "call {order} ({call} {}) asked what no answer holds",
                path.display()
            ),
            Self::KernelName {
                order,
                call,
                path,
                kernel,
            } => write!(
                f,
                "call {order} ({call}) opened {kernel}, but the walk found {}",
                path.display()
            ),
            Self::Changed { order, call, path } => write!(
                f,
                "call {order} ({call}) changed {}, which the run did not make",
                path.display()
            ),
            Self::Moved { path } => write!(f, "{} changed during the walk", path.display()),
            Self::Interpreter { path, why } => {
                write!(f, "the interpreter of {}: {why}", path.display())
            }
            Self::Tree(error) => write!(f, "the question tree: {error}"),
            Self::Unobserved { label } => write!(f, "the walk never saw {label}"),
            Self::Unanswerable { label, field } => {
                write!(f, "the answer for {label} lacks its {field}")
            }
        }
    }
}

impl std::error::Error for Refusal {}

impl From<fastgate_tree::Error> for Refusal {
    fn from(error: fastgate_tree::Error) -> Self {
        Self::Tree(error)
    }
}
