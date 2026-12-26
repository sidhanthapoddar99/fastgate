//! What a run asks of the graph before it writes into it, and what the graph answers. Where the
//! passes decide, they have done so by then, and no answer changes that.

use super::row::{Asked, Built, Row};
use super::work::Work;
use crate::declared::Stamps;
use crate::ordinary::VerdictKey;
use fastgate_base::fs::file::stamped_now;
use fastgate_graph::NameSet;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
    /// The number of what the answering pass rests on beside its key, whose files were just looked
    /// at. `None` when no pass answers.
    pub evidence: Option<i64>,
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
    /// It lays it beside what the passes did. What the run proved itself says nothing of that.
    Compares,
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
    /// The moment of the question.
    pub(super) at: (i64, i64),
}

impl Files {
    /// Those of the checkout at `root`, which is resolved.
    pub fn new(root: &Path, stamps: Arc<Stamps>) -> Self {
        Self {
            root: root.to_owned(),
            stamps,
            at: stamped_now(),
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
    /// The parts of the key of its work.
    pub parts: BTreeMap<String, String>,
    /// What the passes kept of the same run.
    pub pass: Option<PassSide>,
    pub(super) list: List,
}

/// The list of what a result found, in the graph as it was opened or begun anew for the `life`th
/// time in this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct List {
    pub(super) names: NameSet,
    pub(super) life: u32,
}

/// The key of the pass that lies beside a result, as far as it is not that of the work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassSide {
    selector: String,
    parts: BTreeMap<String, String>,
}

impl PassSide {
    pub fn new(pass: &VerdictKey, work: &VerdictKey) -> Self {
        let own = pass.parts.iter();
        let own = own.filter(|(name, value)| work.parts.get(*name) != Some(value));
        Self {
            selector: pass.selector.clone(),
            parts: own.map(|(n, v)| (n.clone(), v.clone())).collect(),
        }
    }

    /// What the passes saw between these two keys of one work, for a person: `self` is the key now.
    /// Nothing when they are one.
    pub fn saw(&self, then: &Self) -> Vec<String> {
        let names = self.parts.keys().chain(then.parts.keys());
        let names: std::collections::BTreeSet<_> = names.collect();
        let moved = |name: &&&String| self.parts.get(**name) != then.parts.get(**name);
        let saw = names.iter().filter(moved);
        let saw: Vec<_> = saw.map(|name| format!("another {name}")).collect();
        if saw.is_empty() && self.selector != then.selector {
            return vec!["a failure or a start since that result".into()];
        }
        saw
    }
}

/// What became of a row that a run told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// The name of the work.
    pub name: String,
    /// Written, or why not.
    pub kept: Result<(), String>,
    /// How the list of what it found differs from that of the result that would have answered, a
    /// line for each name. `None` when there is none to compare with.
    pub others: Option<Vec<String>>,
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
            others: None,
            waiting: None,
        }
    }

    pub(super) fn lost(names: Vec<String>, why: &str) -> Vec<Self> {
        let lost = |name| Self::not(name, why);
        names.into_iter().map(lost).collect()
    }
}

impl Row {
    /// Compares what the run found with the result that would have answered it.
    #[must_use]
    pub fn beside(mut self, proved: &Proved) -> Self {
        self.expects = Some(proved.list);
        self
    }
}
