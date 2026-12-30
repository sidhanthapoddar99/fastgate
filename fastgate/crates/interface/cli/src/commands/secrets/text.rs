//! The command and the gate describe only what the check could establish.

use fastgate_secrets::{Finding, NO_KEY, Report};
use std::collections::HashMap;
use std::fmt::Write as _;

fn count(n: usize, noun: &str) -> String {
    let plural = if n == 1 { "" } else { "s" };
    format!("{n} {noun}{plural}")
}

fn skipped_files(report: &Report) -> bool {
    !report.binary.is_empty() || !report.large.is_empty() || !report.left_out.is_empty()
}

fn summary(report: &Report) -> String {
    let others = report.less_sure.len() + report.accepted.len() + report.excluded;
    let mut out = match (report.findings.len(), &report.unknown, others) {
        (0, Some(_), _) => String::new(),
        (0, None, 0) if !skipped_files(report) => "No leaked key in your change.".to_owned(),
        (0, None, _) => "No finding counts against the gate.".to_owned(),
        (n, _, _) => format!("{}.", count(n, "possible leaked key")),
    };
    if let Some(unknown) = &report.unknown {
        if !out.is_empty() {
            out.push(' ');
        }
        let state = match report.tool {
            None => "Not checked.",
            Some(_) => "Checked only in part.",
        };
        let _ = write!(out, "{state} {}", unknown.why);
    }
    if !report.accepted.is_empty() {
        let _ = write!(out, " {} accepted.", report.accepted.len());
    }
    if report.excluded > 0 {
        let _ = write!(out, " {} excluded by path.", report.excluded);
    }
    if !report.closed.is_empty() {
        let files = count(report.closed.len(), "private file");
        let _ = write!(out, " {files} left unopened.");
    }
    coverage(&mut out, report);
    out
}

fn coverage(out: &mut String, report: &Report) {
    for (n, noun, detail) in [
        (report.binary.len(), "binary file", ""),
        (report.large.len(), "file", " over 10 MB"),
        (report.left_out.len(), "file", " that Betterleaks left out"),
    ] {
        if n > 0 {
            let verb = if n == 1 { "was" } else { "were" };
            let _ = write!(out, " {}{detail} {verb} not looked at.", count(n, noun));
        }
    }
    if !report.less_sure.is_empty() {
        let n = count(report.less_sure.len(), "less certain finding");
        let _ = write!(out, " {n} below the threshold.");
    }
}

pub(in crate::commands) fn line(report: &Report) -> String {
    let mut line = format!("secrets: {}", summary(report));
    if report.unknown.is_some()
        || !report.findings.is_empty()
        || !report.less_sure.is_empty()
        || skipped_files(report)
    {
        line.push_str(" See `fastgate secrets --all`.");
    }
    crate::runview::verdict::single_line(&line)
}

fn paths(out: &mut String, label: &str, files: &[String]) {
    for file in files {
        let _ = writeln!(out, "    {label}: {}", file.escape_debug());
    }
}

pub(super) fn report(report: &Report, all: bool) -> String {
    let mut out = summary(report);
    out.push('\n');
    paths(&mut out, "Not opened", &report.closed);
    if let Some(unknown) = &report.unknown {
        let _ = writeln!(out, "{}", unknown.way_out);
    }
    let entries = listed(&mut out, report, all);
    let dropped = report.less_sure.iter().filter(|f| f.what.ends_with(NO_KEY));
    let dropped: Vec<_> = dropped.map(|f| f.place.location(&f.path, f.line)).collect();
    paths(&mut out, "No whole key", &dropped);
    paths(&mut out, "Over 10 MB", &report.large);
    paths(&mut out, "Left out by Betterleaks", &report.left_out);
    if all {
        paths(&mut out, "Binary", &report.binary);
    } else if !report.binary.is_empty() || !report.less_sure.is_empty() {
        out.push_str("Use `fastgate secrets --all` for binary paths and less certain findings.\n");
    }
    entries.append_to(&mut out);
    out
}

#[derive(Default)]
struct Entries<'a> {
    order: Vec<&'a str>,
    comments: HashMap<&'a str, String>,
}

impl<'a> Entries<'a> {
    fn add(&mut self, id: &'a str, location: &str, label: &str) {
        let comments = self.comments.entry(id).or_insert_with(|| {
            self.order.push(id);
            String::new()
        });
        let _ = writeln!(comments, "    # {}, {label}", location.escape_debug());
    }

    fn append_to(self, out: &mut String) {
        if self.order.is_empty() {
            return;
        }
        out.push_str("\nFor false alarms only, add a reason in .fastgate/fastgate.yaml.\n");
        out.push_str("secrets:\n  accept:\n");
        for id in self.order {
            out.push_str(&self.comments[id]);
            let _ = writeln!(out, "    - fingerprint: {id}\n      reason:");
        }
    }
}

fn listed<'a>(out: &mut String, report: &'a Report, all: bool) -> Entries<'a> {
    let mut entries = Entries::default();
    for found in &report.findings {
        finding(out, found, Some(&mut entries));
    }
    if all && !report.less_sure.is_empty() {
        out.push_str("\nLess certain findings:\n");
        for found in &report.less_sure {
            finding(out, found, Some(&mut entries));
        }
    }
    for entry in &report.accepted {
        finding(out, &entry.finding, None);
        out.push_str("    Accepted");
        if let Some(day) = &entry.until {
            let _ = write!(out, " until {day}");
        }
        let _ = writeln!(out, " because {}", entry.reason.escape_debug());
    }
    entries
}

fn finding<'a>(out: &mut String, found: &'a Finding, entries: Option<&mut Entries<'a>>) {
    let location = found.place.location(&found.path, found.line);
    let (label, remedy) = found.place.words();
    let _ = writeln!(
        out,
        "\n{location}  {}, {} confidence, {label}",
        found.rule,
        found.sure.word()
    );
    let Some(entries) = entries else {
        return;
    };
    let _ = writeln!(out, "    {remedy}");
    if let Some(id) = &found.fingerprint {
        entries.add(id, &location, &label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_secrets::Place;
    use fastgate_workspace::config::Sure;

    #[test]
    fn the_location_and_advice_follow_the_place_even_without_a_file() {
        let id = "abc1234".to_owned();
        let mut found = Finding {
            rule: "sample".into(),
            what: String::new(),
            path: "settings.yaml".into(),
            line: None,
            sure: Sure::High,
            fingerprint: None,
            place: Place::Commit {
                id: id.clone(),
                pushed: false,
                gone: true,
            },
        };
        let mut text = String::new();
        let mut entries = Entries::default();
        finding(&mut text, &found, Some(&mut entries));
        entries.append_to(&mut text);
        assert!(text.contains("settings.yaml  ") && text.contains("commit abc1234 (gone)"));
        assert!(!text.contains("accept:"));
        assert!(text.contains("Change that commit"));
        found.path.clear();
        found.line = Some(3);
        found.fingerprint = Some("a".repeat(64));
        found.place = Place::Message { id, pushed: true };
        text.clear();
        let mut entries = Entries::default();
        finding(&mut text, &found, Some(&mut entries));
        assert!(text.contains("commit message:3") && text.contains("message of abc1234 pushed"));
        assert!(text.contains("turn the old one off"));
        entries.append_to(&mut text);
        assert!(text.contains("# commit message:3, message of abc1234 pushed"));
    }

    #[test]
    fn each_fingerprint_has_one_reason_below_all_its_places() {
        let first = "b".repeat(64);
        let second = "a".repeat(64);
        let mut entries = Entries::default();
        entries.add(&first, "src/lib.rs:8", "not committed");
        entries.add(&second, "src/main.rs:9", "not committed");
        entries.add(&first, "commit message:3", "message of abc1234 pushed");
        let mut text = String::new();
        entries.append_to(&mut text);
        let (_, block) = text.split_once("  accept:\n").unwrap();
        assert_eq!(
            block.lines().collect::<Vec<_>>(),
            [
                "    # src/lib.rs:8, not committed",
                "    # commit message:3, message of abc1234 pushed",
                &format!("    - fingerprint: {first}"),
                "      reason:",
                "    # src/main.rs:9, not committed",
                &format!("    - fingerprint: {second}"),
                "      reason:",
            ]
        );
    }
}
