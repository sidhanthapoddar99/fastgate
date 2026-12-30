//! Two views of the same checkout and period. Switching tabs needs no other Git read.

mod detail;
mod rows;
mod summary;
#[cfg(test)]
mod tests;

use crate::analysis::{Answer, Ask, Says};
use crate::cx::{Cx, Gap};
use crate::pages::lists::More;
use crate::pages::{Copied, Detail, Drawn, Enter, Fixed, PageModel, Room, Section, Tile};
use crate::theme::Role;
use crate::widgets::{cut, panel, wrapped};
use fastgate_quality::{Code, Place};
use ratatui::text::Line;
use std::collections::BTreeMap;
use std::rc::Rc;

const TOP: usize = 10;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    HardPlaces,
    Together,
}

impl Tab {
    pub(crate) const ALL: [Self; 2] = [Self::HardPlaces, Self::Together];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::HardPlaces => "Hard places",
            Self::Together => "Together",
        }
    }
}

pub(super) fn ask(cx: &Cx<'_>) -> Result<Ask, Gap> {
    let scope = cx.scope;
    let project = scope.project().filter(|_| scope.study.export.is_none());
    let Some(id) = project else {
        return Err(Gap::Nothing(
            "This needs one project's folder. Esc, then Enter on a project.".into(),
        ));
    };
    let folder = super::projects::folder(cx, id).ok_or_else(|| {
        Gap::Nothing("No folder is known. Open fastgate tui in this project's checkout.".into())
    })?;
    let since = scope.study.since(scope.code_days, &cx.facts.time);
    Ok(Ask::Code {
        folder: folder.to_owned(),
        words: vec!["code".into(), "--since".into(), since],
    })
}

fn command(cx: &Cx<'_>, ask: &Ask) -> Option<String> {
    let Ask::Code { folder, words } = ask else {
        return None;
    };
    let mut args = vec!["fastgate".into(), "analyze".into()];
    args.extend_from_slice(words);
    if folder != &cx.doc.folder {
        args.extend(["--dir".into(), folder.to_str()?.to_owned()]);
    }
    args.push("--json".into());
    Some(More::command(&args, None).text)
}

struct Quality {
    read: Result<Rc<Answer>, Gap>,
    command: Option<String>,
    summary: Option<Detail>,
}

struct Report<'a> {
    code: &'a Code,
    waits: &'a BTreeMap<String, u64>,
}

impl Report<'_> {
    fn wait(&self, place: &Place) -> Option<String> {
        self.waits.get(&place.part).copied().map(crate::fmt::took)
    }
}

impl Quality {
    fn report(&self) -> Result<Report<'_>, &str> {
        let answer = match &self.read {
            Ok(answer) => answer,
            Err(Gap::Reading) => return Err("Reading the files and their Git history…"),
            Err(gap) => return Err(gap.why()),
        };
        if let Answer::Analyzed(answer) = &**answer
            && let Says::Code { code, waits, .. } = &answer.says
        {
            return Ok(Report { code, waits });
        }
        Err("The answer has no code history. Press r to try again.")
    }
}

pub(super) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let ask = ask(cx);
    let mut page = Quality {
        command: ask.as_ref().ok().and_then(|ask| command(cx, ask)),
        read: ask.and_then(|ask| cx.analyses.answer(&ask)),
        summary: None,
    };
    let items = match page.report() {
        Ok(report) => {
            let items = rows::items(cx.scope.code_tab, report.code);
            page.summary = Some(summary::make(cx, report.code));
            items
        }
        Err(_) => Vec::new(),
    };
    let fixed = Fixed {
        items,
        sorts: &[],
        words: WORDS,
        about: "Where large files change often and which files change together. Enter opens a row. \
                Press t for today, 7, 30 or 365 days and r to read Git again after an edit.",
    };
    (fixed, Box::new(page))
}

const WORDS: &[(&str, &str)] = &[
    (
        "Hard places",
        "Ranked by lines now times commits that changed the file. Merges do not count.",
    ),
    (
        "Grew",
        "Lines added less lines removed over the selected days. The first week can be short.",
    ),
    (
        "An edit waits",
        "The median time to a verdict without queue time. It takes at least five full runs \
         that changed only this part of the project.",
    ),
    (
        "Together",
        "How often both files changed in the same commit, out of the changes to the file \
         that changed less often.",
    ),
];

impl PageModel for Quality {
    fn tiled(&self) -> bool {
        false
    }

    fn tiles(&self, _: &Cx<'_>) -> Vec<Tile> {
        Vec::new()
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        vec![rows::section(cx)]
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        let Ok(report) = self.report() else {
            return Vec::new();
        };
        rows::draw(cx, &report, at, drawn)
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        let text = match (self.report(), cx.scope.code_tab) {
            (Err(why), _) => why,
            (_, Tab::HardPlaces) => "No readable code file changed in this period.",
            (_, Tab::Together) => "No files in different parts changed together often enough.",
        };
        let text = crate::clean::text(text);
        wrapped(cx.theme, Role::Text, &text, cx.wide.min(76))
    }

    fn graph_rows(&self, _: &Cx<'_>) -> u16 {
        self.summary
            .as_ref()
            .map_or(0, |summary| panel::EDGES + summary.lines.len() as u16)
    }

    fn graph(&self, _: &Cx<'_>, room: Room, _: Option<usize>) -> Option<Detail> {
        let summary = self.summary.as_ref()?;
        let lines = summary.lines.iter().take(room.rows.into());
        Some(Detail {
            title: summary.title.clone(),
            right: summary.right.clone(),
            lines: lines.map(|line| cut(line.clone(), room.width)).collect(),
            ..Detail::default()
        })
    }

    fn tells_all(&self) -> bool {
        true
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        let Ok(report) = self.report() else {
            return Detail::default();
        };
        detail::draw(cx, &report, at, room, self.command.as_deref())
    }

    fn enter(&self, _: &Cx<'_>, at: Option<usize>) -> Enter {
        at.map_or(Enter::Nothing, |_| Enter::Setting)
    }

    fn copy(&self, _: &Cx<'_>, _: usize) -> Copied {
        self.command.clone().map_or_else(
            || Copied::Nothing("Choose a project with a known folder.".into()),
            Copied::whole,
        )
    }

    fn page_command(&self) -> Option<&str> {
        self.command.as_deref()
    }

    fn explain(&self, _: &Cx<'_>, _: Option<usize>) -> Vec<(String, String)> {
        let Ok(report) = self.report() else {
            return Vec::new();
        };
        report
            .code
            .unread
            .iter()
            .map(|file| ("Could not read".into(), crate::clean::text(file)))
            .collect()
    }
}
