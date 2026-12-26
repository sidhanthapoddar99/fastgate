//! What a run asks of the graph before it writes into it, and what the graph answers. Where the
//! passes decide, they have done so by then, and no answer changes that.

use super::row::{Asked, Built};
use super::work::Work;
use crate::declared::Stamps;
use fastgate_graph::NameSet;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a run wants to know of one work. It says all of it anew and takes nothing from what is
/// stored.
#[derive(Clone)]
pub struct Question {
    pub work: Work,
    /// Each of these covers what the run asks for.
    pub asked: Vec<Asked>,
    pub builds: Builds,
    /// The number of [`Origin::marks`](super::Origin::marks) as it is now.
    pub marks: Option<u64>,
    pub files: Files,
    pub purpose: Purpose,
    /// Only accept a result made in this checkout.
    pub here_only: bool,
    /// Stricter maximum age than the 30-day store lifetime, when required.
    pub max_age: Option<std::time::Duration>,
}

/// What a run does with an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// It acts on it.
    Decides,
    /// It has acted on it, and asks whether that still stands. An attempt that is not over says
    /// nothing against it, because its failure would be there before anybody hears of it.
    Confirms,
}

/// The builds that a run may take its tests from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Builds {
    /// It makes one of these, so a result of it answers.
    pub sure: Vec<Built>,
    /// It takes one of these where the build folder still holds it, and makes another one else. A
    /// result of it answers where the files say so that the result names.
    pub if_held: Vec<Built>,
}

/// The files beside the keys, as one look of the passes found them.
#[derive(Clone)]
pub struct Files {
    /// The checkout, resolved.
    pub(super) root: PathBuf,
    pub(super) stamps: Arc<Stamps>,
}

impl Files {
    /// Those of the checkout at `root`, which is resolved.
    pub fn new(root: &Path, stamps: Arc<Stamps>) -> Self {
        Self {
            root: root.to_owned(),
            stamps,
        }
    }
}

/// What the graph would have done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// Answered from this result.
    Proved(Box<Proved>),
    /// Run the work, for this reason.
    Unproved(String),
    /// Nobody can tell, for this reason.
    Unknown(String),
}

/// A result that would have answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proved {
    /// The run that it comes from.
    pub run: String,
    pub built: Built,
    pub(super) list: List,
}

/// The list of what a result found, in the graph as it was opened or begun anew for the `life`th
/// time in this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct List {
    pub(super) names: NameSet,
    pub(super) life: u32,
}

/// What became of a row that a run told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// The name of the work.
    pub name: String,
    /// Written, or why not.
    pub kept: Result<(), String>,
    /// The result, when it waits for the word of another process. [`Beside::word`] takes it.
    ///
    /// [`Beside::word`]: super::Beside::word
    pub waiting: Option<Vec<u8>>,
}

impl Written {
    pub(super) fn not(name: String, why: &str) -> Self {
        Self {
            name,
            kept: Err(why.to_owned()),
            waiting: None,
        }
    }

    pub(super) fn lost(names: Vec<String>, why: &str) -> Vec<Self> {
        let lost = |name| Self::not(name, why);
        names.into_iter().map(lost).collect()
    }
}
