//! The cells of a row. Each says in a word what its colour says.

use super::rows::{Project, word};
use super::{
    ADVISORY, FIRST, FIXED, GATE, LOCKFILE, OPEN, PACKAGE, PROJECT, SEVERITY, UNKNOWN, WORST,
};
use crate::cx::Cx;
use crate::fmt;
use crate::say;
use crate::theme::Role;
use crate::widgets::dash;
use fastgate_status::{FindingKind, KnownVulnerability, NotKnown, PackageVerdict, Severity};
use ratatui::text::{Line, Span};

pub(super) fn role(finding: &KnownVulnerability) -> Role {
    match (finding.kind, finding.certain, finding.severity) {
        (FindingKind::Notice, ..) => Role::Dim,
        (FindingKind::Malware, ..) => Role::Bad,
        (FindingKind::Vulnerability, true, Some(severity)) => rated(severity),
        (FindingKind::Vulnerability, ..) => Role::Warn,
    }
}

pub(super) fn rated(severity: Severity) -> Role {
    match severity {
        Severity::Critical | Severity::High => Role::Bad,
        Severity::Medium => Role::Warn,
        Severity::Low => Role::Text,
    }
}

/// Its severity, or that the project accepts it now.
pub(super) fn severity(cx: &Cx<'_>, finding: &KnownVulnerability) -> Span<'static> {
    match finding.accepted.as_ref().filter(|a| !a.over) {
        Some(_) => cx.theme.span(Role::Dim, super::rows::shown(finding)),
        None => cx.theme.span(role(finding), word(finding)),
    }
}

/// What a gate of the project says of its packages.
pub(super) fn gate(
    cx: &Cx<'_>,
    verdict: PackageVerdict,
    fail_on: Option<Severity>,
) -> Span<'static> {
    match (fail_on, verdict) {
        (None, _) => cx.theme.span(Role::Dim, "warns"),
        (Some(_), PackageVerdict::Red) => cx.theme.span(Role::Bad, "✗ red"),
        (Some(_), PackageVerdict::Unknown) => cx.theme.span(Role::Warn, "! stops"),
        (Some(_), PackageVerdict::Passed) => cx.theme.span(Role::Ok, "✓ passes"),
    }
}

pub(super) fn project(cx: &Cx<'_>, p: &Project, column: &str) -> Line<'static> {
    let t = cx.theme;
    match column {
        PROJECT => say::project(cx, &p.id),
        // With nothing found and something unknown, a dash would read as nothing there.
        WORST => match &p.worst {
            Some(worst) => Line::from(severity(cx, worst)),
            None if p.unknown.is_empty() && p.loose.is_empty() => Line::from(t.span(Role::Dim, "none")),
            None => Line::from(t.span(Role::Warn, fmt::UNKNOWN)),
        },
        OPEN => Line::raw(fmt::number(p.open.all() as u64)),
        UNKNOWN => match p.unknown.len() {
            0 => Line::from(dash(t)),
            n => Line::from(t.span(Role::Warn, n.to_string())),
        },
        FIRST => match (&p.first, &p.worst) {
            (Some(first), _) => Line::raw(first.clone()),
            (None, Some(f)) => Line::raw(brief(&f.package, &f.version, f.fixed.as_deref())),
            (None, None) => Line::from(dash(t)),
        },
        GATE => Line::from(gate(cx, p.verdict, p.fail_on)),
        _ => Line::from(t.span(Role::Dim, cx.facts.time.ago(p.checked_ms))),
    }
}

/// `shell 1.2.0 → 1.2.3`.
pub(super) fn brief(package: &str, version: &str, to: Option<&str>) -> String {
    match to {
        Some(to) => format!("{package} {version} → {to}"),
        None => format!("{package} {version}"),
    }
}

pub(super) fn finding(
    cx: &Cx<'_>,
    f: &KnownVulnerability,
    column: &str,
    width: u16,
) -> Line<'static> {
    let t = cx.theme;
    match column {
        SEVERITY => Line::from(severity(cx, f)),
        // The narrow list has no column for the version.
        PACKAGE if cx.narrow() => Line::raw(format!("{} {}", f.package, f.version)),
        PACKAGE => Line::raw(f.package.clone()),
        FIXED => match &f.fixed {
            Some(fixed) => Line::raw(fixed.clone()),
            None => Line::from(t.span(Role::Dim, "no fix")),
        },
        ADVISORY => match f.ids.first() {
            Some(id) => Line::raw(id.clone()),
            None => Line::from(dash(t)),
        },
        LOCKFILE => Line::raw(say::tail(&f.lockfile, width.into())),
        _ => Line::raw(f.version.clone()),
    }
}

pub(super) fn unknown(cx: &Cx<'_>, u: &NotKnown, column: &str, width: u16) -> Line<'static> {
    let t = cx.theme;
    match column {
        SEVERITY => Line::from(t.span(Role::Warn, fmt::UNKNOWN)),
        PACKAGE => Line::raw(match &u.path {
            Some(path) => format!("{path}: {}", u.why),
            None => say::first_up(&u.why),
        }),
        LOCKFILE => Line::raw(say::tail(
            u.path.as_deref().unwrap_or_default(),
            width.into(),
        )),
        _ => Line::from(dash(t)),
    }
}
