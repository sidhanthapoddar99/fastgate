//! Shared rules for the check of leaked keys.

use super::rules::Paths;
use crate::config::keys::secrets::{AcceptSecret, Level, SecretsSection, Sure, valid_fingerprint};
use crate::config::keys::skip::EndDate;
use fastgate_diag::{Diagnostic, codes};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Secrets {
    pub level: Level,
    pub sure: Sure,
    pub accept: Vec<AcceptedSecret>,
    exclude: Paths,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedSecret {
    pub fingerprint: String,
    pub reason: String,
    pub until: Option<String>,
    pub over: bool,
}

impl Secrets {
    pub fn excludes(&self, path: &str) -> bool {
        self.exclude.matches(path)
    }
}

pub(super) fn resolve(
    section: &SecretsSection,
    today: Option<EndDate>,
    faults: &mut Vec<Diagnostic>,
) -> Secrets {
    let accept = section
        .accept
        .iter()
        .map(|entry| accepted(entry, today, faults))
        .collect();
    Secrets {
        level: section.level,
        sure: section.sure,
        accept,
        exclude: Paths::new(&section.exclude, "`secrets.exclude`", faults),
    }
}

fn accepted(
    entry: &AcceptSecret,
    today: Option<EndDate>,
    faults: &mut Vec<Diagnostic>,
) -> AcceptedSecret {
    let bad = &codes::config::BAD_VALUE;
    let fingerprint = &entry.fingerprint.value;
    if !valid_fingerprint(fingerprint) {
        let why = "write the fingerprint as 64 lowercase hex digits";
        faults.push(entry.fingerprint.diagnostic(bad, why));
    }
    if entry.reason.value.trim().is_empty() {
        let why = "give a reason for accepting this finding";
        faults.push(entry.reason.diagnostic(bad, why));
    }
    let until = entry.until.as_ref().map(|day| day.value);
    AcceptedSecret {
        fingerprint: fingerprint.clone(),
        reason: entry.reason.value.clone(),
        until: until.map(|day| day.to_string()),
        over: until.is_some_and(|day| today.is_none_or(|today| day <= today)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Find, FlagValue, LoadOptions, load, load_global, test_project};
    use std::path::Path;

    fn project(root: &Path, main: &str, local: &str) -> LoadOptions {
        test_project::write(
            root,
            &[
                ("fastgate.yaml", main),
                ("local/fastgate.yaml", local),
                ("boundaries/suite.yaml", "paths: [t/**]\n"),
            ],
        );
        LoadOptions::files_only(Find::Upward(root.into()))
    }

    #[test]
    fn only_the_shared_file_can_change_the_gate() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut options = project(root, "", "");
        let rules = load(&options).unwrap().config.secrets;
        assert_eq!((rules.level, rules.sure), (Level::Off, Sure::High));
        options.flags.push(FlagValue::set("secrets.level=fail"));
        assert!(load(&options).is_err());
        let wrong = "secrets: { level: off }\n";
        assert!(load(&project(root, "", wrong)).is_err());
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("fastgate.yaml"), wrong).unwrap();
        assert!(load_global(home.path()).is_err());
    }

    #[test]
    fn a_fingerprint_counts_again_on_its_end_date() {
        let dir = tempfile::tempdir().unwrap();
        let main = format!(
            "secrets:\n  level: fail\n  sure: medium\n  exclude: [tests/**]\n  accept:\n    \
             - {{ fingerprint: {}, reason: sample }}\n    \
             - {{ fingerprint: {}, reason: old, until: 2000-01-01 }}\n",
            "a".repeat(64),
            "b".repeat(64)
        );
        let rules = load(&project(dir.path(), &main, ""))
            .unwrap()
            .config
            .secrets;
        assert_eq!((rules.level, rules.sure), (Level::Fail, Sure::Medium));
        assert!(rules.excludes("tests/data") && !rules.excludes("src/lib.rs"));
        assert!(!rules.accept[0].over && rules.accept[0].until.is_none());
        assert!(rules.accept[1].over);
        assert_eq!(rules.accept[1].until.as_deref(), Some("2000-01-01"));
    }

    #[test]
    fn accepting_a_finding_needs_a_lowercase_fingerprint_and_a_reason() {
        let dir = tempfile::tempdir().unwrap();
        for (id, reason, why) in [
            ("a".repeat(63), "test", "64 lowercase"),
            ("A".repeat(64), "test", "64 lowercase"),
            ("g".repeat(64), "test", "64 lowercase"),
            ("a".repeat(64), " ", "give a reason"),
        ] {
            let main = format!("secrets:\n  accept: [{{ fingerprint: {id}, reason: '{reason}' }}]");
            let faults = load(&project(dir.path(), &main, "")).unwrap_err();
            assert!(faults.iter().any(|f| f.cause.contains(why)), "{faults:?}");
        }
    }
}
