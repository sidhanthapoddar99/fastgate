//! The help topics: concepts that span commands. Each body is a text file beside this one.

use crate::frame::exits;

pub struct Topic {
    pub name: &'static str,
    pub summary: &'static str,
    body: &'static str,
}

impl Topic {
    /// The topic's text, with the shared exit-code table filled in.
    pub fn body(&self) -> String {
        self.body
            .replace("{EXIT_CODES}", &exits::text(&exits::pairs()))
    }
}

pub const ALL: &[Topic] = &[
    Topic {
        name: "config",
        summary: "fast-gate.toml, its layers and where each value comes from",
        body: include_str!("topics/config.txt"),
    },
    Topic {
        name: "selection",
        summary: "which targets a change reaches, and why",
        body: include_str!("topics/selection.txt"),
    },
    Topic {
        name: "exit-codes",
        summary: "what each exit code means",
        body: include_str!("topics/exit-codes.txt"),
    },
    Topic {
        name: "json",
        summary: "the --json document every command prints",
        body: include_str!("topics/json.txt"),
    },
    Topic {
        name: "home",
        summary: "~/.fastgate: what it holds and who writes it",
        body: include_str!("topics/home.txt"),
    },
];

pub fn find(name: &str) -> Option<&'static Topic> {
    ALL.iter().find(|t| t.name == name)
}
