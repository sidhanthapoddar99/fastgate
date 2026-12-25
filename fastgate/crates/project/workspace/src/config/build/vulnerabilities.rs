//! `[vulnerabilities]` resolved: its globs compiled, and each accepted advisory as it stands today.

use crate::config::de::Sourced;
use crate::config::keys::skip::EndDate;
use crate::config::keys::vulnerabilities::{FailOn, VulnerabilitiesSection};
use crate::select::matcher::PatternSet;
use fastgate_diag::{Diagnostic, codes};

/// What the project does with a known vulnerability.
#[derive(Debug, Clone)]
pub struct Vulnerabilities {
    pub fail_on: FailOn,
    pub development: bool,
    pub accept: Vec<Accepted>,
    exclude: Option<PatternSet>,
}

/// One advisory the project accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub id: String,
    pub package: Option<String>,
    pub reason: String,
    /// The day from which it counts again, as `YYYY-MM-DD` in UTC.
    pub until: String,
    /// That day has come.
    pub over: bool,
}

impl PartialEq for Vulnerabilities {
    fn eq(&self, other: &Self) -> bool {
        let of = |rules: &Self| {
            rules
                .exclude
                .as_ref()
                .map(|globs| globs.patterns().to_vec())
        };
        (self.fail_on, self.development, &self.accept)
            == (other.fail_on, other.development, &other.accept)
            && of(self) == of(other)
    }
}

impl Vulnerabilities {
    /// Whether the project leaves out the lockfile or the manifest at `path`.
    pub fn excludes(&self, path: &str) -> bool {
        (self.exclude.as_ref()).is_some_and(|globs| globs.first_match(path).is_some())
    }
}

/// Resolves the section on the day `today`. With no day to compare with, every accepted advisory
/// counts again, because then nothing says that it may still be left.
pub(super) fn resolve(
    section: &VulnerabilitiesSection,
    today: Option<EndDate>,
    faults: &mut Vec<Diagnostic>,
) -> Vulnerabilities {
    let exclude = (!section.exclude.is_empty())
        .then(|| {
            let patterns = super::rules::patterns(&section.exclude, faults);
            PatternSet::new(&patterns, "`vulnerabilities.exclude`", faults)
        })
        .flatten();
    let mut accept = Vec::new();
    for entry in &section.accept {
        let def = &entry.value;
        for text in [Some(&def.id), Some(&def.reason), def.package.as_ref()] {
            if let Some(text) = text.filter(|text| text.value.trim().is_empty()) {
                faults.push(bad(text, "must not be empty"));
            }
        }
        accept.push(Accepted {
            id: def.id.value.trim().to_owned(),
            package: def.package.as_ref().map(|package| package.value.clone()),
            reason: def.reason.value.clone(),
            until: def.until.value.to_string(),
            over: today.is_none_or(|today| def.until.value <= today),
        });
    }
    Vulnerabilities {
        fail_on: section.fail_on,
        development: section.development,
        accept,
        exclude,
    }
}

fn bad(at: &Sourced<String>, why: &str) -> Diagnostic {
    at.diagnostic(&codes::config::BAD_VALUE, why)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Find, LoadOptions, Loaded, load, test_project};

    /// A project whose `vulnerabilities` has these lines.
    fn loaded(lines: &str) -> Result<Loaded, Vec<Diagnostic>> {
        let dir = tempfile::tempdir().expect("a folder");
        let main = format!("vulnerabilities:\n{lines}");
        let main = if lines.is_empty() { "" } else { &main };
        test_project::write(
            dir.path(),
            &[
                ("fastgate.yaml", main),
                ("boundaries/suite.yaml", "paths: [t/**]\n"),
            ],
        );
        load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
    }

    /// The line of one accepted advisory with these settings beside its name.
    fn accept(more: &str) -> String {
        format!("  accept: [{{ id: GHSA-1, {more} }}]\n")
    }

    fn rules(lines: &str) -> Vulnerabilities {
        loaded(lines).expect("loads").config.vulnerabilities.clone()
    }

    fn fault(lines: &str) -> String {
        let faults = loaded(lines).expect_err("a fault");
        assert_eq!(faults.len(), 1, "{faults:#?}");
        faults[0].cause.clone()
    }

    #[test]
    fn a_project_without_the_section_warns_alone() {
        let rules = rules("");
        assert_eq!((rules.fail_on, rules.development), (FailOn::None, true));
        assert!(!rules.excludes("Cargo.lock") && rules.accept.is_empty());
    }

    #[test]
    fn the_section_names_what_is_red_left_out_and_accepted() {
        let lines = "  fail-on: high\n  exclude: [examples/**]\n";
        let until = |day: &str| accept(&format!("reason: r, until: {day}"));
        let set = rules(&format!("{lines}{}", until("2099-01-01")));
        assert_eq!(set.fail_on.severity(), Some("high"));
        assert!(set.excludes("examples/a/Cargo.lock") && !set.excludes("Cargo.lock"));
        assert!(!set.accept[0].over);
        let past = rules(&until("2020-01-01"));
        assert!(past.accept[0].over, "it counts again");
    }

    #[test]
    fn an_entry_without_an_end_or_a_reason_is_refused() {
        assert!(fault(&accept("reason: r")).contains("until"));
        let blank = accept("reason: ' ', until: 2099-01-01");
        assert!(fault(&blank).contains("must not be empty"));
    }
}
