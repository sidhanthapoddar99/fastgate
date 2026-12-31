//! What a person reads: what to do first, the findings by package, what is unknown and how to
//! settle it, and how old the lists are.

use super::steps;
use fastgate_diag::{
    Code, Diagnostic,
    codes::home::{VULNERABILITIES_UNKNOWN, VULNERABLE},
};
use fastgate_vulnerabilities::{About, Detail, Finding, Kind, Refreshed, Report, Severity, Table};
use std::fmt::Write as _;

/// The IDs named on one line before the rest is only counted.
const MOST_IDS: usize = 3;

/// An advisory's own page.
pub(super) fn page(id: &str) -> String {
    format!("https://osv.dev/vulnerability/{id}")
}

pub(super) fn word(severity: Option<Severity>) -> &'static str {
    severity.map_or("unknown", Severity::word)
}

pub(super) fn count(n: usize, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n if one.ends_with('y') => format!("{n} {}ies", one.trim_end_matches('y')),
        n => format!("{n} {one}s"),
    }
}

/// `2 findings: 1 critical, 1 high`.
pub(super) fn findings(report: &Report) -> String {
    let counts = report.counts();
    let all: usize = counts.iter().map(|(_, n)| n).sum();
    let each: Vec<String> = (counts.iter())
        .map(|(severity, n)| match severity {
            Some(severity) => format!("{n} {severity}"),
            None => format!("{n} of unknown severity"),
        })
        .collect();
    match all {
        0 => "no known vulnerability in them".to_owned(),
        all => format!("{}: {}", count(all, "finding"), each.join(", ")),
    }
}

/// `9 packages in 1 lockfile and 28 steps in 4 CI files`.
fn looked(report: &Report) -> String {
    let of = |ci: bool, thing: &str, place: &str| {
        let files: Vec<_> = (report.lockfiles.iter())
            .filter(|file| file.language.is_ci() == ci)
            .collect();
        let things: usize = files.iter().map(|file| file.packages).sum();
        let words = format!("{} in {}", count(things, thing), count(files.len(), place));
        (!files.is_empty()).then_some(words)
    };
    let both = [
        of(false, "package", "lockfile"),
        of(true, "step", "CI file"),
    ];
    let both: Vec<String> = both.into_iter().flatten().collect();
    both.join(" and ")
}

fn checked(out: &mut String, report: &Report) {
    let loose = match report.loose().len() {
        0 => String::new(),
        n => format!("; not known for {}", count(n, "loose version")),
    };
    let unknown = match report.unknown.len() {
        0 => String::new(),
        n => format!("; {} could not be checked", count(n, "thing")),
    };
    // With nothing read, "no known vulnerability" would sound like an answer.
    let _ = match report.lockfiles.is_empty() {
        true if report.unknown.is_empty() => writeln!(out, "No lockfile to check."),
        true => writeln!(out, "Nothing was checked{unknown}."),
        false => writeln!(
            out,
            "Checked {}: {}{loose}{unknown}.",
            looked(report),
            findings(report)
        ),
    };
    if let Some(unread) = report.unread.words() {
        let _ = writeln!(out, "Not looked at: {unread}.");
    }
}

pub(super) fn report(report: &Report, all: bool, now: u64) -> String {
    let mut out = String::new();
    checked(&mut out, report);
    if !report.steps.is_empty() {
        steps::list(&mut out, &report.steps);
        out.push_str("\nFindings:\n");
    }
    listed(&mut out, report, all);
    // The first lines say already which forms nothing reads.
    let unread = report.unread.words();
    let not_checked: Vec<_> = (report.not_checked.iter())
        .filter(|not| Some(*not) != unread.as_ref())
        .collect();
    if !not_checked.is_empty() {
        out.push_str("\nNot checked:\n");
        for not in not_checked {
            let _ = writeln!(out, "  {not}");
        }
    }
    if !report.excluded.is_empty() {
        let _ = writeln!(
            out,
            "\nLeft out by the project: {}",
            report.excluded.join(", ")
        );
    }
    if !report.lists.is_empty() {
        let lists: Vec<String> = (report.lists.iter())
            .map(|list| format!("{} {}", list.language, age(list.refreshed_ms, now)))
            .collect();
        let _ = writeln!(
            out,
            "\nLists read: {}. Source: OSV (osv.dev), CC BY 4.0 and CC0, cut down for fastgate.",
            lists.join(", ")
        );
    }
    out
}

/// The one line at the end of a run and a gate, or nothing. A manifest without a lockfile, and a
/// machine that checks nothing, are in it only for a project whose gate they stop.
pub(super) fn line(report: &Report) -> Option<String> {
    let mut said = Vec::new();
    let mut listed = report.open().next().is_some();
    if listed {
        said.push(summary(report));
    }
    let loose = report.loose();
    if let Some((name, version)) = loose.first() {
        let more = match loose.len() - 1 {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        said.push(format!(
            "not known for {name} {version}{more}, because the file gives no whole version"
        ));
        listed = true;
    }
    let stops = report.fail_on.is_some();
    let mut unknown = (report.unknown.iter()).filter(|unknown| {
        stops || !matches!(unknown.about, About::Off | About::Manifest | About::Finding)
    });
    if let Some(first) = unknown.next() {
        let place = first.path.as_ref().map(|path| format!("{path}: "));
        let place = place.unwrap_or_default();
        let mut one = format!("unknown, {place}{}: {}", first.why, first.settle);
        let more = unknown.count();
        if more > 0 {
            let _ = write!(one, "; {} more could not be checked", count(more, "thing"));
            listed = true;
        }
        said.push(one);
    }
    if said.is_empty() {
        return None;
    }
    let list = if listed {
        ". `fastgate vulnerabilities` lists them"
    } else {
        ""
    };
    let line = format!("vulnerabilities: {}{list}", said.join("; "));
    Some(crate::runview::verdict::single_line(&line))
}

fn summary(report: &Report) -> String {
    let mut found = findings(report);
    steps::updates(&mut found, &report.steps);
    let mut red = report.open().filter(|finding| finding.red);
    if let Some(least) = report.fail_on
        && let Some(first) = red.next()
    {
        let _ = write!(found, "; red from {least} on: {}", brief(first));
        let more = red.count();
        if more > 0 {
            let _ = write!(found, " and {more} more");
        }
    }
    found
}

/// `web 1.2.0 (GHSA-web1) → 1.2.3`.
fn brief(finding: &Finding) -> String {
    let found = &finding.found;
    let id = found.ids.first().map(String::as_str).unwrap_or_default();
    let fix = fix(&[finding]);
    format!("{} {} ({id}){fix}", found.package, version(finding))
}

/// The version, with what it stands for where that is not one version: `v4 (every 4.x)`.
fn version(finding: &Finding) -> String {
    let found = &finding.found;
    stands_for(&found.version, found.named.stands_for(&found.version))
}

pub(super) fn stands_for(version: &str, meaning: Option<String>) -> String {
    match meaning {
        Some(meaning) => format!("{version} ({meaning})"),
        None => version.to_owned(),
    }
}

/// The findings the project calls red, as the errors that fail it.
pub(super) fn red(report: &Report) -> impl Iterator<Item = Diagnostic> {
    let red = report.findings.iter().filter(|finding| finding.red);
    red.map(|finding| {
        let cause = format!("{}: {}", finding.lockfile, brief(finding));
        Diagnostic::error(&VULNERABLE, cause)
    })
}

/// What could not be checked: the errors that stop a pass, or warnings beside a red finding.
pub(super) fn unknown(
    report: &Report,
    make: impl Fn(&'static Code, String) -> Diagnostic,
) -> impl Iterator<Item = Diagnostic> {
    report.unknown.iter().map(move |unknown| {
        let place = unknown.path.as_ref().map(|path| format!("{path}: "));
        let cause = format!("{}{}", place.unwrap_or_default(), unknown.why);
        make(&VULNERABILITIES_UNKNOWN, cause).note(&unknown.settle)
    })
}

/// The findings: by package, or every one on its own.
fn listed(out: &mut String, report: &Report, all: bool) {
    let shown: Vec<&Finding> = (report.findings.iter())
        .filter(|finding| all || finding.open() || finding.loose())
        .collect();
    let mut groups: Vec<Vec<&Finding>> = Vec::new();
    for finding in shown {
        let same = |group: &&mut Vec<&Finding>| {
            let first = group[0];
            !all && first.found.package == finding.found.package
                && first.found.version == finding.found.version
                && first.loose() == finding.loose()
                && first.lockfile == finding.lockfile
        };
        match groups.iter_mut().find(same) {
            Some(group) => group.push(finding),
            None => groups.push(vec![finding]),
        }
    }
    for group in &groups {
        one(out, group);
    }
    let hidden = report
        .findings
        .iter()
        .filter(|finding| !finding.open() && !finding.loose())
        .count();
    if hidden > 0 && !all {
        let _ = writeln!(
            out,
            "\n{} more, a notice or accepted: `fastgate vulnerabilities --all` lists them.",
            count(hidden, "record")
        );
    }
}

/// One package with its findings, the worst first.
fn one(out: &mut String, group: &[&Finding]) {
    let first = group[0];
    let found = &first.found;
    let label = match (found.kind, found.certain) {
        _ if first.loose() => "not known",
        (Kind::Notice, _) => "notice",
        (Kind::Malware, _) => "malware",
        (Kind::Vulnerability, false) => "unknown",
        (Kind::Vulnerability, true) => word(found.severity),
    };
    let red = if first.red { ", red" } else { "" };
    let fix = fix(group);
    let _ = writeln!(
        out,
        "\n{label}{red}  {} {}{fix}",
        found.package,
        version(first)
    );
    if !found.title.is_empty() {
        let _ = writeln!(out, "    {}", found.title);
    }
    let ids: Vec<&str> = group
        .iter()
        .filter_map(|f| f.found.ids.first())
        .map(String::as_str)
        .collect();
    let more = match ids.len().saturating_sub(MOST_IDS) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let named = ids[..ids.len().min(MOST_IDS)].join(", ");
    let _ = writeln!(out, "    {named}{more}");
    let mut place = first.lockfile.clone();
    if let Some(lines) = found.named.place() {
        let _ = write!(place, ", {lines}");
    }
    if let Some(by) = found.by.as_ref().filter(|by| **by != found.package) {
        let _ = write!(place, ", brought in by {by}");
    }
    if found.development {
        place.push_str(", only for development");
    }
    let _ = writeln!(out, "    {place}");
    if let Some(accept) = &first.accepted {
        let state = if accept.over {
            "was accepted until"
        } else {
            "accepted until"
        };
        let _ = writeln!(out, "    {state} {}: {}", accept.until, accept.reason);
    }
}

/// The version that ends every finding of the group, or that one has none.
fn fix(group: &[&Finding]) -> String {
    if group[0].loose() {
        return ": only some of those are affected, so write the whole version".to_owned();
    }
    let fixes: Option<Vec<&str>> = group.iter().map(|f| f.found.fixed.as_deref()).collect();
    match fixes {
        Some(fixes) => {
            let language = group[0].language;
            let fix = fastgate_vulnerabilities::latest(language, &fixes).unwrap_or_default();
            format!(" → {fix}")
        }
        None if group.len() == 1 => ", no fixed version is known".to_owned(),
        None => ", not every finding has a fixed version".to_owned(),
    }
}

/// `3 hours ago`.
fn age(at: Option<u64>, now: u64) -> String {
    const HOUR: u64 = 60 * 60 * 1000;
    let Some(at) = at else {
        return "never".to_owned();
    };
    let hours = usize::try_from(now.saturating_sub(at) / HOUR).unwrap_or(usize::MAX);
    match hours {
        0 => "less than an hour ago".to_owned(),
        1..48 => format!("{} ago", count(hours, "hour")),
        hours => format!("{} ago", count(hours / 24, "day")),
    }
}

pub(super) fn refreshed(done: &[Refreshed], table: &Table, source: &str, now: u64) -> String {
    let mut out = String::new();
    for one in done {
        let _ = match &one.outcome {
            Ok(0) => writeln!(out, "{}: nothing changed", one.language),
            Ok(records) => writeln!(out, "{}: read {}", one.language, count(*records, "record")),
            Err(why) => {
                let state = table.state(one.language).ok().flatten().unwrap_or_default();
                let kept = match state.refreshed_ms {
                    Some(at) => format!("the list from {} stays", age(Some(at), now)),
                    None => "there is no list yet".to_owned(),
                };
                writeln!(out, "{}: could not be read: {why}; {kept}", one.language)
            }
        };
    }
    let wanted = table.languages().unwrap_or_default();
    match done.is_empty() {
        true if wanted.is_empty() => {
            "No project on this machine uses a list.\n".to_owned()
        }
        true => "Another refresh just read the lists.\n".to_owned(),
        false => format!("{out}Source: {source}\n"),
    }
}

pub(super) fn shown(found: &[Detail]) -> String {
    let mut out = String::new();
    for one in found {
        let severity = match one.kind {
            Kind::Notice => "a notice".to_owned(),
            Kind::Malware => "malware".to_owned(),
            Kind::Vulnerability => format!("severity {}", word(one.severity)),
        };
        let _ = writeln!(out, "{}  {}, {severity}", one.id, one.language);
        if !one.title.is_empty() {
            let _ = writeln!(out, "    {}", one.title);
        }
        if !one.aliases.is_empty() {
            let _ = writeln!(out, "    also {}", one.aliases.join(", "));
        }
        let _ = writeln!(out, "    {}", page(&one.id));
    }
    out
}
