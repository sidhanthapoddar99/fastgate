//! The help topics: concepts that span commands. Each body is a text file beside this one.

use crate::frame::exits;
use fastgate_store::{Area, Kind, VERSION_FILE};
use std::fmt::Write;

pub(crate) struct Topic {
    pub name: &'static str,
    pub summary: &'static str,
    body: &'static str,
}

impl Topic {
    /// The topic's text, with the shared exit-code table and the home's layout filled in.
    pub(crate) fn body(&self) -> String {
        self.body
            .replace("{EXIT_CODES}", &exits::text(&exits::pairs()))
            .replace("{HOME_LAYOUT}", &layout())
    }
}

pub(crate) const ALL: &[Topic] = &[
    Topic {
        name: "config-files",
        summary: "fastgate.toml, its layers and where each value comes from",
        body: include_str!("topics/config-files.txt"),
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
        name: "home-folder",
        summary: "~/.fastgate: what it holds and who writes it",
        body: include_str!("topics/home-folder.txt"),
    },
];

pub(crate) fn find(name: &str) -> Option<&'static Topic> {
    ALL.iter().find(|t| t.name == name)
}

/// The home's entries, from the layout the home crate owns.
fn layout() -> String {
    let mut out =
        format!("  {VERSION_FILE:<14} the format written and the oldest format that can use it\n");
    for area in Area::ALL {
        let name = match area.kind() {
            Kind::File => area.name().to_owned(),
            Kind::Dir => format!("{}/", area.name()),
            Kind::PerProject => format!("{}/<id>/", area.name()),
        };
        let _ = writeln!(out, "  {name:<14} {} ({})", area.holds(), area.owner());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_topic_shares_a_commands_name() {
        for t in ALL {
            assert!(
                crate::commands::ALL.iter().all(|s| s.name != t.name),
                "topic `{}` hides the command of the same name",
                t.name
            );
        }
    }

    #[test]
    fn the_home_topic_lists_every_area() {
        let body = find("home-folder").expect("topic").body();
        for area in Area::ALL {
            assert!(body.contains(area.holds()), "{}", area.name());
        }
    }
}
