//! Integrations: how each coding agent learns fastgate. One box per agent with the commands that
//! add fastgate's skill, in order, and a last box with the guide any agent can read at once. The
//! commands come from the program, which prints the same ones in its help, so they never differ.

#[cfg(test)]
mod tests;

use crate::catalogue::Integration;
use crate::cx::{Agents, Cx};
use crate::pages::{
    Column, Copied, Detail, Drawn, Enter, Fixed, Item, PageModel, Room, RowKey, Section, Tile,
};
use crate::theme::Role;
use crate::widgets::wrapped;
use ratatui::text::Line;

/// The box every agent can use without a plugin.
const ANY: &str = "Teach any agent now";
/// The command that prints the guide.
const GUIDE: &str = "fastgate --skill";

const ABOUT: &str = "How to add fastgate's skill to your coding agents. With it an agent picks \
                     and runs the checks a change needs and reads what failed.";

const WORDS: &[(&str, &str)] = &[
    (
        "Skill",
        "What an agent reads to use fastgate: which command to run after a change, and how to \
         read the result.",
    ),
    ("Copy", "c or Enter copies the selected command."),
];

/// One command: the agent it is for, what it does and the command.
struct Step {
    agent: String,
    does: String,
    command: String,
}

struct Integrations {
    steps: Vec<Step>,
    /// How many agents the program listed; `None` while it is asked.
    agents: Option<usize>,
}

pub(super) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let listed: &[Integration] = match cx.agents {
        Agents::Read(listed) => listed,
        Agents::NotAsked | Agents::Reading => &[],
    };
    let mut steps = Vec::new();
    for agent in listed {
        let step = |(does, command): &(String, String)| Step {
            agent: agent.agent.clone(),
            does: does.clone(),
            command: command.clone(),
        };
        steps.extend(agent.steps.iter().map(step));
    }
    steps.push(Step {
        agent: ANY.to_owned(),
        does: "Print the guide; an agent reads it and goes on".to_owned(),
        command: GUIDE.to_owned(),
    });
    let agents = matches!(cx.agents, Agents::Read(_)).then_some(listed.len());
    let page = Integrations { steps, agents };
    let fixed = Fixed {
        items: page.items(),
        sorts: &[],
        words: WORDS,
        about: ABOUT,
    };
    (fixed, Box::new(page))
}

impl Integrations {
    /// The boxes' names, in the order the agents came.
    fn groups(&self) -> Vec<&str> {
        let mut names: Vec<&str> = Vec::new();
        for step in &self.steps {
            if names.last() != Some(&step.agent.as_str()) {
                names.push(&step.agent);
            }
        }
        names
    }

    fn items(&self) -> Vec<Item> {
        let groups = self.groups();
        let item = |(at, step): (usize, &Step)| Item {
            key: RowKey(format!("integration:{at}")),
            group: groups.iter().position(|g| *g == step.agent).unwrap_or(0),
            find: format!("{} {} {}", step.agent, step.does, step.command).to_lowercase(),
            vals: Vec::new(),
        };
        self.steps.iter().enumerate().map(item).collect()
    }

    /// The cells the widest step's words take, so every box lines its commands up.
    fn does_cells(&self) -> u16 {
        let widest = self.steps.iter().map(|s| s.does.chars().count()).max();
        u16::try_from(widest.unwrap_or(0))
            .unwrap_or(u16::MAX)
            .clamp(10, 48)
    }
}

impl PageModel for Integrations {
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        let t = cx.theme;
        let agents = match self.agents {
            Some(n) => Line::from(t.span(Role::Text, n.to_string())),
            None => Line::from(t.span(Role::Dim, "reading")),
        };
        let heads = [("Agents", 0), ("The skill", 0), ("Any agent", 0)];
        Tile::row(
            &heads,
            [
                (
                    agents,
                    Line::from(t.span(Role::Dim, "with a plugin to add")),
                ),
                (
                    Line::from(t.span(Role::Text, "runs the checks")),
                    Line::from(t.span(Role::Dim, "a change needs, and reads them")),
                ),
                (
                    Line::from(t.span(Role::Accent, GUIDE)),
                    Line::from(t.span(Role::Dim, "prints the guide")),
                ),
            ],
        )
    }

    fn sections(&self, _: &Cx<'_>) -> Vec<Section> {
        let does = self.does_cells();
        let section = |name: &&str| {
            let columns = vec![Column::left("Stage", does), Column::rest("Command")];
            Section::new(Some((*name).to_owned()), false, columns)
        };
        self.groups().iter().map(section).collect()
    }

    fn row(&self, cx: &Cx<'_>, at: usize, _: Drawn<'_>) -> Vec<Line<'static>> {
        let Some(step) = self.steps.get(at) else {
            return Vec::new();
        };
        let t = cx.theme;
        vec![
            Line::from(t.span(Role::Text, step.does.clone())),
            Line::from(t.span(Role::Accent, step.command.clone())),
        ]
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        wrapped(
            cx.theme,
            Role::Dim,
            "Asking fastgate which agents it knows.",
            60,
        )
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        let Some(step) = self.steps.get(at) else {
            return Detail::titled(cx, "Integrations", "", Vec::new());
        };
        let width = room.width.max(20);
        let mut lines = wrapped(cx.theme, Role::Text, &step.does, width);
        lines.extend(wrapped(cx.theme, Role::Accent, &step.command, width));
        Detail::titled(cx, step.agent.clone(), "", lines)
    }

    fn enter(&self, _: &Cx<'_>, at: Option<usize>) -> Enter {
        match at.and_then(|at| self.steps.get(at)) {
            Some(_) => Enter::Copy,
            None => Enter::Nothing,
        }
    }

    fn copy(&self, _: &Cx<'_>, at: usize) -> Copied {
        match self.steps.get(at) {
            Some(step) => Copied::Text {
                text: step.command.clone(),
                folder: None,
                note: None,
            },
            None => Copied::Nothing("Pick a command to copy.".into()),
        }
    }

    fn explain(&self, _: &Cx<'_>, _: Option<usize>) -> Vec<(String, String)> {
        Vec::new()
    }
}
