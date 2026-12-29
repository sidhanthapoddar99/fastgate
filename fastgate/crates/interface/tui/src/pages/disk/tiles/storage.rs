//! The selected project's storage, and one command to inspect before doing anything.
use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Detail, Room};
use crate::theme::Role;
use crate::widgets::wrapped;
use fastgate_status::{SpaceLevel, Storage, StoredProject};
use ratatui::text::Line;

fn size(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| fmt::UNKNOWN.into(), fmt::disk)
}

fn space(cx: &Cx<'_>) -> (Role, String) {
    let home = cx.disks().ok().and_then(fastgate_status::Disks::home);
    let level = home.filter(|f| f.free.is_some()).and_then(|f| f.level);
    let (role, word) = match level {
        Some(SpaceLevel::Fine) => (Role::Text, "fine"),
        Some(SpaceLevel::Watch) => (Role::Warn, "watch"),
        Some(SpaceLevel::Critical) => (Role::Warn, "critical"),
        None => (Role::Dim, "unknown"),
    };
    let free = size(home.and_then(|f| f.free));
    let floor = size(home.and_then(|f| f.floor_bytes));
    (role, format!("Space {word} · {free} free · floor {floor}"))
}

pub(in crate::pages::disk) fn summary(cx: &Cx<'_>, room: Room, at: Option<usize>) -> Detail {
    let storage = cx.storage();
    let project = storage.and_then(|s| at.and_then(|i| s.projects.get(i)));
    let total = size(storage.and_then(|s| s.total_bytes));
    let title = format!("Project storage · {total} in fastgate's home");
    let mut lines = Vec::new();
    let (role, level) = space(cx);
    let label = match project {
        Some(p) => format!("{}  {}", cx.facts.names.project(&p.project), size(p.bytes)),
        None if storage.is_some_and(|s| s.projects.is_empty()) => "No projects".into(),
        None if storage.is_some() => "All projects".into(),
        None => "Projects unknown".into(),
    };
    let width = usize::from(room.width).saturating_sub(fmt::cells(&level) + 3);
    lines.push(Line::from(vec![
        cx.theme.span(Role::Text, fmt::fit(&label, width)),
        cx.theme.span(role, format!("   {level}")),
    ]));
    lines.extend(action(cx, project, room.width));
    if let Some(p) = project {
        lines.extend(wrapped(cx.theme, Role::Text, &breakdown(p), room.width));
    }
    if let Some(store) = storage {
        lines.extend(wrapped(
            cx.theme,
            Role::Dim,
            &cleanup(cx, store, project),
            room.width,
        ));
    }
    lines.truncate(usize::from(room.rows));
    Detail::titled(cx, &title, "", lines)
}

/// Whether the disk has room, so nothing is to be done about it.
pub(in crate::pages::disk) fn fine(cx: &Cx<'_>) -> bool {
    let home = cx.disks().ok().and_then(fastgate_status::Disks::home);
    home.and_then(|f| f.level) == Some(SpaceLevel::Fine)
}

pub(in crate::pages::disk) const FINE: &str = "Nothing to do. Daily cleanup runs automatically.";

pub(in crate::pages::disk) fn command<'a>(
    cx: &Cx<'_>,
    project: Option<&'a StoredProject>,
) -> Option<&'a str> {
    let level = cx
        .disks()
        .ok()
        .and_then(fastgate_status::Disks::home)
        .and_then(|f| f.level);
    // The free space is live. Never offer a preview left from a different level.
    if let Some(p) = project
        && cx.storage().is_some_and(|s| s.level == level)
    {
        return p.command.as_deref();
    }
    (level != Some(SpaceLevel::Fine)).then_some("fastgate projects")
}

fn action(cx: &Cx<'_>, project: Option<&StoredProject>, width: u16) -> Vec<Line<'static>> {
    let Some(command) = command(cx, project) else {
        return vec![Line::raw(FINE)];
    };
    let action = match command {
        "fastgate projects" => "Inspect",
        s if s.starts_with("fastgate cache") => "Preview cache cleanup",
        _ => "Preview removing history and cache",
    };
    let short = if fmt::cells(action) + fmt::cells(command) + 3 > usize::from(width) {
        "Preview only"
    } else {
        action
    };
    if fmt::cells(short) + 3 + fmt::cells(command) > usize::from(width) {
        return vec![Line::raw("Copy the full preview command with c")];
    }
    vec![Line::from(vec![
        cx.theme.span(Role::Dim, format!("{short} · ")),
        cx.theme.span(Role::Text, command.to_owned()),
    ])]
}

fn breakdown(p: &StoredProject) -> String {
    let mut parts = [
        ("builds", p.builds),
        ("passes", p.passes),
        ("logs", p.logs),
        ("graph", p.graph),
        ("leftovers", p.removed),
    ];
    parts.sort_by_key(|(_, b)| std::cmp::Reverse(*b));
    parts
        .into_iter()
        .filter(|(_, b)| *b != Some(0))
        .map(|(name, b)| format!("{name} {}", size(b)))
        .chain([fmt::count(p.runs, "run", "runs")])
        .collect::<Vec<_>>()
        .join(" · ")
}

fn cleanup(cx: &Cx<'_>, s: &Storage, project: Option<&StoredProject>) -> String {
    let ago = |n: Option<u64>| {
        n.and_then(|n| i64::try_from(n).ok())
            .map_or_else(|| fmt::UNKNOWN.into(), |n| cx.facts.time.ago(n))
    };
    let read = ago(cx.builds().ok().map(|b| b.measured_at_ms));
    let last = ago(s.last_cleanup_ms);
    let next = project
        .and_then(|p| p.next_bytes)
        .map_or_else(|| fmt::UNKNOWN.into(), |n| format!("~{}", fmt::disk(n)));
    let rules = s.retention.as_ref().map_or_else(
        || "Retention unknown".into(),
        |r| {
            format!(
                "History {}d · cache {}d · old builds {}d, keep {}",
                r.history_days, r.cache_days, r.old_builds_after_days, r.old_builds_keep
            )
        },
    );
    format!("Measured {read} · last cleanup {last} · next {next} · {rules}")
}
