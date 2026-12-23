//! The pages of what fastgate will do next: each says what it will be, and reads nothing.

#[cfg(test)]
mod tests;

use crate::cx::Cx;
use crate::pages::{
    Column, Copied, Detail, Drawn, Enter, Fixed, Page, PageModel, Room, Section, Tile,
};
use crate::theme::Role;
use crate::widgets::wrapped;
use ratatui::text::Line;

struct Soon {
    page: Page,
}

pub(super) fn model(page: Page) -> (Fixed, Box<dyn PageModel>) {
    let fixed = Fixed {
        items: Vec::new(),
        sorts: &[],
        words: &[],
        about: ABOUT,
    };
    (fixed, Box::new(Soon { page }))
}

const ABOUT: &str = "A page for what fastgate will do next. It shows nothing that is measured yet.";

/// What the page will do, in a few plain lines. `None`: the page is there, and is no plan.
pub(super) fn plan(page: Page) -> Option<&'static [&'static str]> {
    Some(match page {
        Page::RemoteCi => &[
            "Run fastgate's checks in CI and on your other machines over ssh, under the same \
             rules as here.",
            "Passes and builds are shared both ways: CI starts from what your worktrees already \
             proved, and a worktree from what CI proved.",
        ],
        Page::Analytics => &[
            "Where the time and the machine went, and why: over a period, between two versions, \
             or in an export from another machine.",
            "Today `fastgate analyze` tells it on the command line, for a period or for one run.",
        ],
        Page::SlopGuard => &[
            "Catch what agent-written code tends to get wrong: tests weakened until they pass, \
             the same fix tried again and again, copied code, and code that nothing uses.",
            "Each finding names the file and the change that caused it.",
        ],
        Page::CodeQuality => &[
            "Where the code is hard to read or to change, whoever wrote it: functions and files \
             that grew too long or too complex, state hidden in flags, and comments that do not \
             help.",
            "Whether the modules, crates and packages are well divided, and which of them use \
             each other in a circle.",
            "Each finding names its place and one way out.",
        ],
        _ => return None,
    })
}

impl PageModel for Soon {
    fn tiles(&self, _: &Cx<'_>) -> Vec<Tile> {
        Vec::new()
    }

    fn sections(&self, _: &Cx<'_>) -> Vec<Section> {
        let title = Some(self.page.title().to_owned());
        vec![Section::new(title, false, vec![Column::rest("What")])]
    }

    fn row(&self, _: &Cx<'_>, _: usize, _: Drawn<'_>) -> Vec<Line<'static>> {
        Vec::new()
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        let width = cx.wide.clamp(20, 76);
        let mut lines = Vec::new();
        for text in plan(self.page).unwrap_or_default() {
            lines.extend(wrapped(cx.theme, Role::Text, text, width));
            lines.push(Line::default());
        }
        lines.push(Line::from(cx.theme.span(Role::Accent, "Coming soon")));
        lines
    }

    fn detail(&self, _: &Cx<'_>, _: usize, _: Room) -> Detail {
        // The page has no rows, so nothing is ever told of one.
        Detail::details(Line::default(), Vec::new())
    }

    fn enter(&self, _: &Cx<'_>, _: Option<usize>) -> Enter {
        Enter::Nothing
    }

    fn copy(&self, _: &Cx<'_>, _: usize) -> Copied {
        Copied::Nothing("Nothing to copy yet: this page is coming soon.".into())
    }

    fn explain(&self, _: &Cx<'_>, _: Option<usize>) -> Vec<(String, String)> {
        Vec::new()
    }
}
