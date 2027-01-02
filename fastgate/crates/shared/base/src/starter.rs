//! Who started this command: a coding agent, a person at a terminal, a CI server or a script.
//!
//! The nearest agent among the processes above decides, because an agent that another one started
//! inherits its variables. The variables come second, for a container or a background service
//! that hides the agent's process. What the evidence does not settle is `Unknown`, never a guess.

mod agents;

pub use agents::{is_mark, is_shell_default};

use crate::process::{self, Ancestor, Identity};
use crate::terminal::{self, Typed};
use agents::AGENTS;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Starter {
    Agent {
        name: String,
        /// Tells this agent's sessions apart. `None` when only its variables gave it away.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
    Person,
    Ci,
    Script,
    /// Not settled, not recorded, or a kind that a newer fastgate wrote.
    #[default]
    #[serde(other)]
    Unknown,
}

/// The folder that every machine of Devin has.
const DEVIN_FOLDER: &str = "/opt/.devin";

static FOUND: OnceLock<Starter> = OnceLock::new();

struct Evidence {
    /// The processes above, nearest first.
    above: Vec<Ancestor>,
    /// None of them stayed unread.
    whole: bool,
    /// The agents that the environment names.
    told: Vec<String>,
    ci: bool,
    typed: Typed,
}

/// What a CI server sets in every job. Most set `CI`; the others set only their own.
pub const CI: [&str; 5] = [
    "CI",
    "TF_BUILD",
    "JENKINS_URL",
    "TEAMCITY_VERSION",
    "CODEBUILD_BUILD_ID",
];

/// Whether the variables say that a CI job runs this, also when an agent started it there.
fn named_ci<T: AsRef<str>>(value: impl Fn(&str) -> Option<T>) -> bool {
    let on = |value: T| !matches!(value.as_ref(), "" | "0" | "false");
    CI.iter().any(|name| value(name).is_some_and(on))
}

/// The same of this process's own variables.
pub fn in_ci() -> bool {
    named_ci(|name| std::env::var(name).ok())
}

impl Evidence {
    fn read() -> Self {
        let (above, whole) = process::ancestors();
        let variables: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
            .collect();
        let mut told = agents::told(variables.iter().map(|(n, v)| (n.as_str(), v.as_str())));
        if told.is_empty() && Path::new(DEVIN_FOLDER).is_dir() {
            told.push("Devin".into());
        }
        Self {
            above,
            whole,
            told,
            ci: named_ci(|name| Some(&variables.iter().find(|(n, _)| n == name)?.1)),
            typed: terminal::typed(),
        }
    }

    /// `session` gives the key of the agent's process.
    fn settle(&self, session: impl FnOnce(u32) -> Option<String>) -> Starter {
        let nearest = self.above.iter().find_map(|process| {
            let program = process.program.as_str();
            let agent = AGENTS.iter().find(|a| a.programs.contains(&program))?;
            Some((agent.name, process.pid))
        });
        if let Some((name, pid)) = nearest {
            return Starter::Agent {
                name: name.into(),
                session: session(pid),
            };
        }
        match (self.told.as_slice(), self.typed) {
            ([name], _) => Starter::Agent {
                name: name.clone(),
                session: None,
            },
            // One runs inside the other, and nothing says which.
            ([_, _, ..], _) => Starter::Unknown,
            ([], _) if self.ci => Starter::Ci,
            ([], _) if !self.whole => Starter::Unknown,
            ([], Typed::AtPrompt) => Starter::Person,
            ([], Typed::Unclear) => Starter::Unknown,
            ([], Typed::NoTerminal) => Starter::Script,
        }
    }
}

impl Starter {
    /// Who started this command, looked up once.
    pub fn of_this_process() -> &'static Starter {
        FOUND.get_or_init(|| Evidence::read().settle(session))
    }

    /// Takes the answer of the fastgate process that started or restarted this one, which still
    /// had the variables. It counts only before the first look.
    pub fn take_over(self) {
        let _ = FOUND.set(self);
    }

    /// In a word or two, for a person.
    pub fn label(&self) -> &str {
        match self {
            Self::Agent { name, .. } => name,
            Self::Person => "you",
            Self::Ci => "CI",
            Self::Script => "script",
            Self::Unknown => "unknown",
        }
    }

    /// The same three values that [`Starter::from_parts`] takes: the kind, an agent's name and its
    /// session.
    pub fn parts(&self) -> (&'static str, Option<&str>, Option<&str>) {
        match self {
            Self::Agent { name, session } => ("agent", Some(name), session.as_deref()),
            Self::Person => ("person", None, None),
            Self::Ci => ("ci", None, None),
            Self::Script => ("script", None, None),
            Self::Unknown => ("unknown", None, None),
        }
    }

    pub fn from_parts(kind: Option<&str>, name: Option<String>, session: Option<String>) -> Self {
        match (kind, name) {
            (Some("agent"), Some(name)) => Self::Agent { name, session },
            (Some("person"), _) => Self::Person,
            (Some("ci"), _) => Self::Ci,
            (Some("script"), _) => Self::Script,
            _ => Self::Unknown,
        }
    }
}

/// A short key of the agent's process on this boot. It is one way, so it names no process.
fn session(pid: u32) -> Option<String> {
    let agent = Identity::of(pid).ok()??;
    let boot = process::boot_id().ok()?;
    let key = Sha256::digest(format!("{pid} {} {boot}", agent.birth.number()));
    Some(crate::hex::encode(&key[..8]))
}

#[cfg(test)]
mod tests;
