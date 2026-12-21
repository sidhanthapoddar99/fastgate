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
    use crate::config::{Find, LoadOptions, Loaded, load};

    const ACCEPT: &str = "[[vulnerabilities.accept]]\nid = \"GHSA-1\"\nreason = \"r\"\nuntil = ";

    fn loaded(text: &str) -> Result<Loaded, Vec<Diagnostic>> {
        let dir = tempfile::tempdir().expect("a folder");
        let file = dir.path().join("fastgate.toml");
        let text = format!("[boundary.suite]\npaths = [\"t/**\"]\n{text}");
        crate::config::migrate::write_test_project(&file, text).expect("written");
        load(&LoadOptions::files_only(Find::File(file)))
    }

    fn rules(text: &str) -> Vulnerabilities {
        loaded(text).expect("loads").config.vulnerabilities.clone()
    }

    fn fault(text: &str) -> String {
        let faults = loaded(text).expect_err("a fault");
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
        let text = "[vulnerabilities]\nfail-on = \"high\"\nexclude = [\"examples/**\"]\n";
        let set = rules(&format!("{text}{ACCEPT}2099-01-01\n"));
        assert_eq!(set.fail_on.severity(), Some("high"));
        assert!(set.excludes("examples/a/Cargo.lock") && !set.excludes("Cargo.lock"));
        assert!(!set.accept[0].over);
        let past = rules(&format!("{ACCEPT}2020-01-01\n"));
        assert!(past.accept[0].over, "it counts again");
    }

    #[test]
    fn an_entry_without_an_end_or_a_reason_is_refused() {
        let no_end = "[[vulnerabilities.accept]]\nid = \"GHSA-1\"\nreason = \"r\"\n";
        assert!(fault(no_end).contains("until"));
        let blank = format!("{}2099-01-01\n", ACCEPT.replace("\"r\"", "\" \""));
        assert!(fault(&blank).contains("must not be empty"));
    }
}
