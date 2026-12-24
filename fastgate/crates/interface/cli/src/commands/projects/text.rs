//! The table of projects, and what a removal says around it.

use super::{Done, Listed, total};
use crate::commands::status::age;
use fastgate_base::format;
use fastgate_projects::Project;
use std::fmt::Write as _;

const HEAD: [&str; 8] = [
    "project", "runs", "last run", "logs", "passes", "builds", "graph", "mark",
];

/// `fastgate projects`: a line for each project, and the sum below them.
pub(super) fn list(listed: &[Listed]) -> String {
    if listed.is_empty() {
        return "fastgate keeps nothing of any project yet\n".into();
    }
    let rows = listed.iter().map(|one| {
        let mut cells = cells(&one.project);
        cells.push(next(one));
        (cells, folder(&one.project))
    });
    let mut out = table(&[&HEAD[..], &["next clean-up"]].concat(), rows);
    let all = || listed.iter().map(|one| &one.project);
    let _ = writeln!(out, "{}", sum(all()));
    let stopped = all().filter(|one| one.removal_began_ms.is_some());
    if stopped.count() > 0 {
        out.push_str(
            "A removal that was stopped is finished by the next `fastgate projects remove` with \
             --apply, or by a run on another day.\n",
        );
    }
    out
}

/// `74 projects, 11415 runs, 253.0 GiB in fastgate's home`.
fn sum<'a>(all: impl Iterator<Item = &'a Project> + Clone) -> String {
    let runs: u64 = all.clone().map(|one| one.runs).sum();
    let bytes = size(total(all.clone()));
    format!(
        "{}, {runs} runs, {bytes} in fastgate's home",
        count(all.count())
    )
}

/// What goes by itself, such as `3.1 GiB, 12 runs`.
fn next(one: &Listed) -> String {
    let Some(next) = &one.next_cleanup else {
        return size(None);
    };
    match (next.bytes(), next.runs) {
        (Some(0), Some(0)) => "nothing".to_owned(),
        (bytes, Some(0)) => size(bytes),
        (bytes, Some(1)) => format!("{}, 1 run", size(bytes)),
        (bytes, Some(runs)) => format!("{}, {runs} runs", size(bytes)),
        (_, None) => size(None),
    }
}

fn count(projects: usize) -> String {
    match projects {
        1 => "1 project".to_owned(),
        n => format!("{n} projects"),
    }
}

fn size(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "unknown".to_owned(), format::bytes)
}

/// A line of `rows` for each project, whose last cell is its folder.
fn table(head: &[&str], rows: impl Iterator<Item = (Vec<String>, String)>) -> String {
    let head = head.iter().map(|&name| name.to_owned()).collect();
    let mut lines = vec![(head, "folder of the last run".to_owned())];
    lines.extend(rows);
    let mut wide = vec![0; lines[0].0.len()];
    for (cells, _) in &lines {
        for (wide, cell) in wide.iter_mut().zip(cells) {
            *wide = (*wide).max(cell.chars().count());
        }
    }
    let mut out = String::new();
    for (cells, folder) in &lines {
        for (at, (cell, &wide)) in cells.iter().zip(&wide).enumerate() {
            // The numbers stand to the right, so their digits meet.
            let _ = match at {
                1 | 3..=6 => write!(out, "{cell:>wide$}  "),
                _ => write!(out, "{cell:<wide$}  "),
            };
        }
        let _ = writeln!(out, "{folder}");
    }
    out
}

fn cells(one: &Project) -> Vec<String> {
    let bytes = one.bytes.unwrap_or_default();
    vec![
        one.project.clone(),
        one.runs.to_string(),
        one.last_run_ms.map_or_else(|| "none kept".to_owned(), age),
        size(bytes.logs),
        size(bytes.passes),
        size(bytes.builds),
        size(bytes.graph),
        mark(one),
    ]
}

fn mark(one: &Project) -> String {
    let marks = [
        (one.active.is_some(), "active"),
        (one.temporary, "temporary"),
        (one.folder_gone, "gone"),
        (one.removal_began_ms.is_some(), "half removed"),
    ];
    let marks: Vec<&str> = marks
        .iter()
        .filter(|(is, _)| *is)
        .map(|(_, name)| *name)
        .collect();
    marks.join(", ")
}

fn folder(one: &Project) -> String {
    let folder = one.folder.as_deref().unwrap_or("not known");
    match one.checkouts {
        0 | 1 => folder.to_owned(),
        n => format!("{folder} (+{})", n - 1),
    }
}

/// `fastgate projects remove`: what goes, or went, and what stays.
pub(super) fn removal(done: &Done) -> String {
    let mut out = String::new();
    for earlier in &done.finished {
        let _ = writeln!(
            out,
            "Finished the removal of {earlier} that was stopped. What came after it began stays."
        );
    }
    let went = done.remove.iter().filter(|row| row.removed == done.applied);
    let rows: u64 = went.clone().map(|row| row.rows).sum();
    let went: Vec<Project> = went.map(|row| row.project.clone()).collect();
    if went.is_empty() {
        out.push_str(match done.applied {
            true => "Nothing was removed.\n",
            false => "Nothing would be removed.\n",
        });
    } else {
        let did = if done.applied {
            "Removed"
        } else {
            "Would remove"
        };
        let _ = writeln!(
            out,
            "{did} {} ({rows} rows of the history):",
            sum(went.iter())
        );
        let rows = went.iter().map(|one| (cells(one), folder(one)));
        out.push_str(&table(&HEAD, rows));
        if !done.applied {
            out.push_str(
                "Nothing was removed. --apply removes them, and that can not be undone. The sums of \
                 a day by who started the runs name no project, so they stay as they are.\n",
            );
        }
        if went.iter().any(|one| one.folder_gone && !one.temporary) {
            out.push_str("A folder on a disk that is not mounted looks as if it were gone.\n");
        }
    }
    if !done.stay.is_empty() {
        out.push_str("These stay:\n");
        for kept in &done.stay {
            let _ = writeln!(out, "  {}: {}", kept.project, kept.why);
        }
    }
    out
}
