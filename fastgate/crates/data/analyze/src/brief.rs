//! Shared short form for the CLI and Improve. The full evidence stays in the JSON message.

use crate::rebuilds::GIT_REPAIR;
use crate::{MissAdvice, RamAdvice, RebuildAdvice, WriteAdvice};
use fastgate_analytics::outcome::FAILED;
use fastgate_base::format::{bytes, duration};
use std::cmp::Reverse;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheAmount {
    Written(u64),
    Output(u64),
    Check(u64),
}

impl CacheAmount {
    pub fn label(self) -> String {
        match self {
            Self::Written(n) | Self::Output(n) => bytes(n),
            Self::Check(ms) => duration(ms),
        }
    }
}

pub struct CacheBrief {
    pub amount: CacheAmount,
    pub title: String,
    pub action: String,
    pub other_outcome: Option<String>,
}

impl WriteAdvice {
    /// Keep the larger comparison first. A measured total and a ceiling cannot be added.
    pub fn briefs(rows: &[Self]) -> Vec<(&Self, CacheBrief)> {
        let mut positions = BTreeMap::<_, usize>::new();
        let mut entries: Vec<(&Self, CacheBrief)> = Vec::new();
        for row in rows {
            let key = (&row.project, &row.target);
            if let Some(&at) = positions.get(&key) {
                let brief = &mut entries[at].1;
                brief.other_outcome = Some(format!(
                    "{} runs wrote {} (median). {}",
                    row.color(),
                    bytes(row.median_bytes),
                    row.comparison().1
                ));
            } else {
                positions.insert(key, entries.len());
                entries.push((row, row.brief()));
            }
        }
        entries
    }

    fn color(&self) -> &'static str {
        if self.outcome == FAILED {
            "red"
        } else {
            "green"
        }
    }

    pub fn brief(&self) -> CacheBrief {
        let color = self.color();
        let title = format!(
            "{}  {}: {color} runs wrote {} (median)",
            self.code,
            self.target,
            bytes(self.median_bytes)
        );
        let (amount, action) = self.comparison();
        CacheBrief {
            amount,
            title,
            action,
            other_outcome: None,
        }
    }

    fn comparison(&self) -> (CacheAmount, String) {
        let action = if self.outcome == FAILED {
            "Check for repeated failure dumps."
        } else {
            "Check for repeated fixture copies or traces."
        };
        if self.potential_bytes == 0 {
            let total = bytes(self.written_bytes);
            (
                CacheAmount::Written(self.written_bytes),
                format!("{action} {} runs wrote {total} in all.", self.measured),
            )
        } else {
            let basis = if self.pass_median_bytes.is_some() {
                "green median"
            } else {
                "lightest positive pass"
            };
            let limit = bytes(self.potential_bytes);
            let base = bytes(self.baseline_bytes);
            (
                CacheAmount::Output(self.potential_bytes),
                format!("{action} Matching the {base} {basis} could save at most {limit}."),
            )
        }
    }
}

impl RebuildAdvice {
    pub fn brief(&self) -> CacheBrief {
        let (found, action) = match self.edits {
            Some(edits) => (
                format!("{edits} edits built {} again", self.it_and_others()),
                format!(
                    "Move what changes often into a package that few others use. Each edit wrote {} and took {} on average.",
                    bytes(self.average_bytes.unwrap_or(0)),
                    duration(self.average_ms)
                ),
            ),
            None => (
                format!(
                    "{} runs built {} again, and no file had changed",
                    self.runs,
                    self.it_and_others()
                ),
                format!("It watches Git's {}. {GIT_REPAIR}", self.watched()),
            ),
        };
        CacheBrief {
            amount: self
                .written_bytes
                .map_or(CacheAmount::Check(self.time_ms), CacheAmount::Written),
            title: format!("{}  {}: {found}", self.code, self.package),
            action,
            other_outcome: None,
        }
    }
}

impl RamAdvice {
    pub fn brief(&self) -> CacheBrief {
        CacheBrief {
            amount: CacheAmount::Written(self.written_bytes),
            title: format!("{}  {}", self.code, self.title),
            action: self.action.clone(),
            other_outcome: None,
        }
    }
}

impl MissAdvice {
    pub(crate) fn cause(&self) -> (&str, &str, Option<&str>) {
        (&self.project, &self.input, self.first_name.as_deref())
    }

    pub fn group_next(&self) -> &[String] {
        match self.next.as_slice() {
            [project @ .., flag, _] if self.group_checks > 1 && flag == "--target" => project,
            args => args,
        }
    }

    /// The rows are already ordered by check time, highest first.
    pub fn briefs(rows: &[Self]) -> Vec<(&Self, CacheBrief)> {
        let mut groups = BTreeMap::new();
        for row in rows.iter().filter(|row| row.group_check_ms >= 30_000) {
            let names = groups.entry(row.cause()).or_insert_with(Vec::new);
            if names.len() < 3 {
                names.push(row);
            }
        }
        let mut entries: Vec<_> = groups
            .into_values()
            .map(|top| (top[0], top[0].brief(&top)))
            .collect();
        entries.sort_by_key(|(row, _)| Reverse(row.group_check_ms));
        entries
    }

    fn brief(&self, top: &[&Self]) -> CacheBrief {
        let input = self.first_name.as_deref().unwrap_or(&self.input);
        let action = match input.strip_prefix(fastgate_analytics::commands::WhyRan::PATH_FOLDER) {
            Some(folder) if self.input == "environment" => format!(
                "If no check, recipe or service needs `{folder}`, add it to `checks.path.remove` in .fastgate/fastgate.yaml."
            ),
            _ => action(&self.input).to_owned(),
        };
        let mut names = top
            .iter()
            .map(|r| r.target.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        if self.group_checks > top.len() {
            names.push_str(&format!(" and {} more", self.group_checks - top.len()));
        }
        let subject = match self.group_checks {
            1 => "1 check missed its pass".to_owned(),
            n => format!("{n} checks missed their pass"),
        };
        CacheBrief {
            amount: CacheAmount::Check(self.group_check_ms),
            other_outcome: None,
            title: format!(
                "{}  {input} changed: {subject} {} times",
                self.code, self.group_misses
            ),
            action: format!(
                "At most {} of check time across {names}. {}",
                duration(self.group_check_ms),
                action
            ),
        }
    }
}

pub(crate) fn action(input: &str) -> &'static str {
    match input {
        "environment" => "Check which shell or task launcher sets it each run.",
        "tools" => "Check which setup step installs or selects the tools on each run.",
        "toolchain" => "Check the version manager and the toolchain selected in each checkout.",
        _ => "Check the project settings and any overrides supplied by the launcher.",
    }
}
