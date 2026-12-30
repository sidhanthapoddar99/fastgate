//! One way to describe where a key was seen and how to deal with it.

use crate::Place;

impl Place {
    pub fn location(&self, path: &str, line: Option<u32>) -> String {
        let name = match self {
            Self::Message { .. } => "commit message",
            _ => path,
        };
        match line {
            Some(line) => format!("{name}:{line}"),
            None => name.to_owned(),
        }
    }

    /// The short label and the next action, shared by every view.
    pub fn words(&self) -> (String, &'static str) {
        let (kind, id, pushed, gone) = match self {
            Self::Files => {
                return (
                    "not committed".into(),
                    "Take it out of the change and read it from the environment or a secret store.",
                );
            }
            Self::Commit { id, pushed, gone } => ("commit", id, *pushed, *gone),
            Self::Message { id, pushed } => ("message of", id, *pushed, false),
        };
        let short = id.get(..7).unwrap_or(id);
        let mut label = format!("{kind} {short}");
        let action = if pushed {
            label.push_str(" pushed");
            "Make a new key and turn the old one off, because others may have it."
        } else {
            "Change that commit too, because removing the line leaves the key in Git's history."
        };
        if gone {
            label.push_str(" (gone)");
        }
        (label, action)
    }
}
