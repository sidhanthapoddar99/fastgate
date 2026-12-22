//! Export: one zip of what fastgate keeps on this machine, to send its maintainers when it goes
//! wrong. One row per folder of the zip; Enter on any of them writes it, and the boxes on top say
//! how far it got and where it went. The program writes it, as `fastgate export` does.

#[cfg(test)]
mod tests;

use crate::cx::Cx;
use crate::export::Export;
use crate::fmt;
use crate::pages::{
    Column, Copied, Detail, Drawn, Enter, Fixed, Item, PageModel, Room, RowKey, Section, Tile,
};
use crate::theme::Role;
use crate::widgets::wrapped;
use fastgate_base::secret::BEFORE_SHARING;
use ratatui::text::Line;

const ABOUT: &str = "One zip of fastgate's logs, records and settings, for its maintainers to \
                     find what went wrong. Secrets, paths and names are taken out first; read it \
                     before you send it.";

const WORDS: &[(&str, &str)] = &[
    (
        "Taken out",
        "Secrets, and credentials after Bearer, a secret flag or a URL's user, become \
         [redacted], the home becomes ~, other paths become <path>, and the projects', the \
         host's and the account's names become <project>, <host> and <user>, as in fastgate \
         report.",
    ),
    (
        "Never in it",
        "An environment file, such as .env, never goes in, wherever it lies, and a link is \
         never followed.",
    ),
    (
        "Read it first",
        "The run logs hold whatever the tests printed, and no scrubber knows every secret.",
    ),
    (
        "Command",
        "fastgate export writes the same zip without the view.",
    ),
];

/// Each folder of the zip and what it holds, in the order it is written.
const PARTS: [(&str, &str); 5] = [
    (
        "settings",
        "The keys each config file sets; a value only where it cannot be a credential",
    ),
    (
        "analytics",
        "Every record of the store, one JSON line per row, binary values left out",
    ),
    (
        "fastgate",
        "fastgate's own records: the queue's runs and peaks, drafted reports",
    ),
    (
        "run-logs",
        "The kept run logs and the records of past runs, as project-1, project-2 …",
    ),
    (
        "manifest.json",
        "The version, the system, what each folder holds, and what was left out",
    ),
];

struct ExportPage;

pub(super) fn model(_: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let item = |(at, (folder, holds)): (usize, &(&str, &str))| Item {
        key: RowKey(format!("export:{at}")),
        group: 0,
        find: format!("{folder} {holds}").to_lowercase(),
        vals: Vec::new(),
    };
    let fixed = Fixed {
        items: PARTS.iter().enumerate().map(item).collect(),
        sorts: &[],
        words: WORDS,
        about: ABOUT,
    };
    (fixed, Box::new(ExportPage))
}

impl PageModel for ExportPage {
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        let t = cx.theme;
        let line = |role, text: String| Line::from(t.span(role, text));
        let zip = match cx.export {
            Export::NotStarted => (
                line(Role::Dim, "not written".into()),
                "Enter writes it".into(),
            ),
            Export::Writing(None) => (line(Role::Accent, "writing".into()), "starting".into()),
            Export::Writing(Some(p)) => (
                line(Role::Accent, "writing".into()),
                format!("{} of {} files", fmt::number(p.done), fmt::number(p.of)),
            ),
            Export::Wrote(w) => (
                line(Role::Ok, fmt::disk(w.bytes)),
                fmt::count(w.files, "file", "files"),
            ),
            Export::Failed(_) => (line(Role::Bad, "not written".into()), "it failed".into()),
        };
        let taken = match cx.export {
            Export::Wrote(w) => fmt::number(w.taken_out),
            _ => "secrets".into(),
        };
        let heads = [
            ("Zip", 0),
            ("Goes to", 0),
            ("Taken out", 0),
            ("Before you share it", 0),
        ];
        Tile::row(
            &heads,
            [
                (zip.0, line(Role::Dim, zip.1)),
                (
                    line(Role::Text, "Downloads".into()),
                    line(Role::Dim, "else your home".into()),
                ),
                (
                    line(Role::Text, taken),
                    line(Role::Dim, "paths and names".into()),
                ),
                (
                    line(Role::Warn, "Review this zip".into()),
                    line(Role::Dim, "logs can hold secrets".into()),
                ),
            ],
        )
    }

    fn sections(&self, _: &Cx<'_>) -> Vec<Section> {
        let columns = vec![Column::left("Folder", 13), Column::rest("Holds")];
        vec![Section::new(
            Some("What the zip holds".into()),
            false,
            columns,
        )]
    }

    fn row(&self, cx: &Cx<'_>, at: usize, _: Drawn<'_>) -> Vec<Line<'static>> {
        let Some((folder, holds)) = PARTS.get(at) else {
            return Vec::new();
        };
        let t = cx.theme;
        vec![
            Line::from(t.span(Role::Accent, *folder)),
            Line::from(t.span(Role::Text, *holds)),
        ]
    }

    fn empty(&self, _: &Cx<'_>) -> Vec<Line<'static>> {
        Vec::new()
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        let (folder, holds) = PARTS.get(at).copied().unwrap_or(("", ""));
        let width = room.width.max(20);
        let mut lines = wrapped(cx.theme, Role::Text, holds, width);
        lines.extend(wrapped(cx.theme, Role::Dim, &said(cx.export), width));
        lines.push(Line::default());
        lines.extend(wrapped(cx.theme, Role::Warn, BEFORE_SHARING, width));
        Detail::titled(cx, folder, "", lines)
    }

    fn enter(&self, _: &Cx<'_>, _: Option<usize>) -> Enter {
        Enter::Export
    }

    fn copy(&self, cx: &Cx<'_>, _: usize) -> Copied {
        match cx.export {
            Export::Wrote(w) => Copied::Text {
                text: w.path.clone(),
                folder: None,
                note: None,
            },
            _ => Copied::Nothing("Export first; then c copies the zip's path.".into()),
        }
    }

    fn explain(&self, _: &Cx<'_>, _: Option<usize>) -> Vec<(String, String)> {
        Vec::new()
    }
}

/// Where the export stands, in a sentence.
fn said(export: &Export) -> String {
    match export {
        Export::NotStarted => "Enter writes the zip in Downloads.".into(),
        Export::Writing(None) => "Writing the zip.".into(),
        Export::Writing(Some(p)) => format!(
            "Writing {}: {} of {} files.",
            p.part,
            fmt::number(p.done),
            fmt::number(p.of)
        ),
        Export::Wrote(w) => w.said(),
        Export::Failed(why) => format!("No zip was written: {why}"),
    }
}
