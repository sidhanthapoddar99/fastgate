//! Whether the walk gives a call the outcome the recorder logged, and what the call asked of the
//! object or name its lookup ended on.
//!
//! A lookup error the walk reproduces is kept as the answer of the name that failed. An error on
//! an object the walk found is kept only when the object's kind decides it, as `EEXIST` for a
//! create or `EISDIR` for a folder opened to write. Any other error, such as a permission that
//! depends on who asked, is not the tree's to decide, so the call is not kept.

use crate::live::is_lookup;
use fastgate_answer::Kind;
use fastgate_observe::{Act, Follow, Outcome, Question};
use fastgate_tree::Ask;

/// What the walk found where a call's lookup ended.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Found {
    Object(Kind),
    /// The lookup failed with this error, by strace's name for it, or `None` for an error no
    /// lookup of the tree decides.
    Error(Option<&'static str>),
}

impl Found {
    pub fn describe(self) -> String {
        match self {
            Self::Object(kind) => format!("a {kind:?}"),
            Self::Error(Some(name)) => name.to_owned(),
            Self::Error(None) => "an error no lookup decides".to_owned(),
        }
    }
}

/// Why a call is not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Miss {
    /// The walk gave another outcome than the one logged.
    Mismatch,
    /// The logged error is not one the tree decides.
    Undecided,
    /// The call asked what no answer holds.
    Unanswered,
}

/// What `question` asked of where its lookup ended, when the walk gives it its logged outcome.
pub(crate) fn ask(question: &Question, found: Found, kernel_device: bool) -> Result<Ask, Miss> {
    match (&question.outcome, found) {
        (Outcome::Ok, Found::Object(kind)) => succeeded(question, kind, kernel_device),
        (Outcome::Error(logged), Found::Error(Some(walked))) if logged == walked => Ok(Ask::EXISTS),
        (Outcome::Error(logged), Found::Object(kind)) => failed(question, logged, kind),
        (Outcome::Error(_), Found::Error(None)) => Err(Miss::Undecided),
        _ => Err(Miss::Mismatch),
    }
}

/// A call that succeeded on an object of `kind`. Every open counts as reading, because a later
/// `fstat` or read on its descriptor is not traced.
fn succeeded(question: &Question, kind: Kind, kernel_device: bool) -> Result<Ask, Miss> {
    let (ask, fits) = match question.act {
        Act::Open => return opened(question, kind, kernel_device),
        Act::Stat if matches!(question.call, "access" | "faccessat" | "faccessat2") => {
            return Err(Miss::Unanswered);
        }
        Act::Stat => (Ask::STAT, true),
        Act::ReadLink => (Ask::LINK, kind == Kind::Link),
        Act::Exec => (Ask::EXEC, kind == Kind::File),
        Act::Chdir => (Ask::ENTER, kind == Kind::Directory),
        Act::List => (Ask::LIST, kind == Kind::Directory),
        Act::Change if question.is_advisory_lock() => (Ask::READ, kind == Kind::File),
        Act::Attributes | Act::FileSystem | Act::Change => return Err(Miss::Unanswered),
    };
    if fits { Ok(ask) } else { Err(Miss::Mismatch) }
}

fn opened(question: &Question, kind: Kind, kernel_device: bool) -> Result<Ask, Miss> {
    if question.flag("O_DIRECTORY") && kind != Kind::Directory {
        return Err(Miss::Mismatch);
    }
    if kernel_device {
        return Ok(Ask::READ);
    }
    if question.flag("O_PATH") {
        // fstat can still read metadata through an O_PATH descriptor.
        return Ok(Ask::STAT);
    }
    if matches!(kind, Kind::File | Kind::Directory) {
        Ok(Ask::READ)
    } else {
        Err(Miss::Unanswered)
    }
}

/// A call that failed with `logged` on an object of `kind` the walk found.
fn failed(question: &Question, logged: &str, kind: Kind) -> Result<Ask, Miss> {
    let act = question.act;
    let decided = match logged {
        "EEXIST" => act == Act::Change || question.flag("O_EXCL"),
        "EISDIR" => kind == Kind::Directory,
        "ENOTDIR" => kind != Kind::Directory && wants_a_folder(question),
        "ELOOP" => kind == Kind::Link && act == Act::Open && question.follow == Follow::NoFollow,
        "EINVAL" => kind != Kind::Link && act == Act::ReadLink,
        "EACCES" => kind != Kind::File && act == Act::Exec,
        "ENOEXEC" => kind == Kind::File && act == Act::Exec,
        _ => false,
    };
    match (decided, logged) {
        (true, "ENOEXEC") => Ok(Ask::READ),
        (true, _) => Ok(Ask::EXISTS),
        (false, logged) if is_lookup(logged) => Err(Miss::Mismatch),
        _ => Err(Miss::Undecided),
    }
}

fn wants_a_folder(question: &Question) -> bool {
    question.flag("O_DIRECTORY")
        || question.flag("AT_REMOVEDIR")
        || matches!(question.act, Act::Chdir | Act::List)
        || question.call == "rmdir"
}
