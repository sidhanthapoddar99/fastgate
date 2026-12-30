//! Keep evidence of the places each rule checked alongside its findings.

use super::Check;
use super::template::Bindings;
use fastgate_diag::Location;
use fastgate_workspace::config::InspectLevel;
use serde::Serialize;

#[derive(Debug, Default)]
pub struct Report {
    pub counts: Vec<Counts>,
    pub findings: Vec<Finding>,
    pub unread: Vec<Unread>,
}

#[derive(Debug, Default, Serialize)]
pub struct Counts {
    pub rule: String,
    pub places: usize,
    pub broken: usize,
    pub excepted: usize,
    pub missed: usize,
    pub folders: Vec<String>,
    pub filename: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub rule: String,
    pub at: Location,
    pub says: String,
    pub way_out: String,
    pub level: InspectLevel,
}

#[derive(Debug, Serialize)]
pub struct Unread {
    pub rule: String,
    pub file: String,
    pub reason: String,
    pub blocking: bool,
}

impl Check<'_> {
    /// Mark overlapping exceptions, even if an earlier one already matched.
    pub(super) fn exempt(&mut self, path: &str, values: &Bindings) -> bool {
        let mut matched = false;
        for (pattern, used) in &mut self.except {
            if pattern.matches(path, values) {
                *used = true;
                matched = true;
            }
        }
        matched
    }

    pub(super) fn unread(&mut self, file: &str, reason: &str, blocking: bool) {
        let gap = self
            .unread
            .entry(file.to_owned())
            .or_insert_with(|| Unread {
                rule: self.counts.rule.clone(),
                file: file.to_owned(),
                reason: reason.to_owned(),
                blocking,
            });
        gap.blocking |= blocking;
    }

    pub(super) fn problem(&mut self, at: Location, says: String) {
        self.finding(at, says, self.rule.level);
    }

    fn finding(&mut self, at: Location, says: String, level: InspectLevel) {
        self.counts.broken += 1;
        self.out.findings.push(Finding {
            rule: self.counts.rule.clone(),
            at,
            says: format!("{says}. {}", self.rule.why),
            way_out: self.rule.instead.clone().unwrap_or_default(),
            level,
        });
    }

    pub(super) fn finish(mut self) {
        // An unread file might have supplied a value that needs an exception.
        if !self.unread.values().any(|gap| gap.blocking) {
            if self.counts.places == 0 {
                let why = "this rule guards nothing, update its paths or remove it";
                self.finding(self.rule.at.clone(), why.into(), InspectLevel::Fail);
            }
            let rule = self.rule;
            let patterns = std::mem::take(&mut self.except);
            for (entry, (pattern, used)) in rule.except.iter().zip(patterns) {
                if !used {
                    let path = pattern.fill(&Bindings::new());
                    let why = format!("exception `{path}` matches nothing, update or remove it");
                    self.problem(entry.at.clone(), why);
                }
            }
        }
        self.out.unread.extend(self.unread.into_values());
        self.out.counts.push(self.counts);
    }
}
