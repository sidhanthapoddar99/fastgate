//! What the run graph would have done with a target, laid beside what the passes did. The passes
//! alone decided.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Whether the graph would have given the target the same answer as the passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Together {
    BothReuse,
    BothRun,
    OnlyPassesReuse,
    /// Possibly a wrong green, until somebody knows what the passes saw.
    OnlyGraphReuses,
    /// Nobody can say what the graph would have done.
    NotCompared,
}

/// How a target ended that the graph would not have run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Afterwards {
    /// It found what the graph's result had found.
    Same,
    /// It is green over other cases or files.
    OtherCases,
    /// It is red, and nobody can say that it is so over the same files.
    Red,
    /// It is red over the very files that the graph would have called green.
    WrongGreen,
    /// Nothing says it, such as after a run that was stopped.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Compared {
    pub result: Together,
    /// Whether the run graph decided this target, rather than only looking on beside the passes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub decided: bool,
    /// Why the graph would have run the target, or why nobody can say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The run whose result the graph would have given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// What the passes saw and the graph did not, when only the graph would have answered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saw: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub afterwards: Option<Afterwards>,
    /// The first names that only one of the two results has, or that ended another way.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<String>,
    /// Both keys, when only the graph would have answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<Keys>,
}

/// The parts of both keys, each a hash.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Keys {
    /// What the graph finds the target by.
    pub graph: BTreeMap<String, String>,
    /// What the passes looked for.
    pub passes: BTreeMap<String, String>,
}

impl Compared {
    pub fn new(result: Together) -> Self {
        Self {
            result,
            decided: false,
            why: None,
            origin: None,
            saw: Vec::new(),
            afterwards: None,
            others: Vec::new(),
            keys: None,
        }
    }

    /// Each text that may name a file or a case.
    pub fn texts(&mut self) -> impl Iterator<Item = &mut String> {
        let lists = self.saw.iter_mut().chain(&mut self.others);
        self.why.iter_mut().chain(lists)
    }
}
