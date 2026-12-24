//! Facts in a box: each on a line of its own under its name, in groups with an empty line between
//! two of them.

use crate::theme::Role;
use crate::theme::Theme;
use crate::widgets::details::named_id_line;
use crate::widgets::{under, wrapped};
use ratatui::text::Line;

/// The names take no more cells than this.
const NAMES: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fact {
    pub(crate) name: String,
    pub(crate) says: String,
    pub(crate) role: Role,
    /// It is a run's ID, which `i` and its button copy.
    pub(crate) is_id: bool,
}

pub(crate) type Group = Vec<Fact>;

impl Fact {
    pub(crate) fn new(name: impl Into<String>, says: impl AsRef<str>) -> Self {
        Self {
            name: name.into(),
            says: crate::clean::text(says.as_ref()),
            role: Role::Text,
            is_id: false,
        }
    }

    /// The ID of the run that a row is about.
    pub(crate) fn id(name: impl Into<String>, id: impl AsRef<str>) -> Self {
        Self {
            is_id: true,
            ..Self::new(name, id)
        }
    }

    pub(crate) fn colour(self, role: Role) -> Self {
        Self { role, ..self }
    }

    /// The fact, when there is something to say.
    pub(crate) fn maybe(name: &str, says: Option<impl AsRef<str>>) -> Option<Self> {
        says.map(|says| Self::new(name, says))
    }
}

/// The groups that hold something, every value in one column.
pub(crate) fn lines(t: &Theme, groups: &[Group], width: u16) -> Vec<Line<'static>> {
    let all = groups.iter().flatten();
    let names = all.map(|fact| crate::fmt::cells(&fact.name)).max();
    let names = u16::try_from(names.unwrap_or(0).min(NAMES) + 2).unwrap_or(u16::MAX);
    let mut lines = Vec::new();
    for group in groups.iter().filter(|group| !group.is_empty()) {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        for fact in group {
            if fact.is_id {
                lines.push(named_id_line(t, (&fact.name, &fact.says), (width, names)));
                continue;
            }
            let says = wrapped(t, fact.role, &fact.says, width.saturating_sub(names));
            lines.extend(under(t, (&fact.name, names), says));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Scheme;
    use crate::widgets::plain;

    #[test]
    fn each_fact_has_its_name_and_groups_stand_apart() {
        let groups = [
            vec![Fact::new("Runs", "12"), Fact::new("Core time", "3h 2m")],
            Vec::new(),
            vec![Fact::new("Why", "a long text that needs a second line")],
        ];
        let lines = lines(&Theme::plain(Scheme::Violet), &groups, 32);
        let lines: Vec<String> = lines.iter().map(|line| plain(&line.spans)).collect();
        assert_eq!(
            lines,
            [
                "Runs       12",
                "Core time  3h 2m",
                "",
                "Why        a long text that",
                "           needs a second line"
            ]
        );
    }
}
