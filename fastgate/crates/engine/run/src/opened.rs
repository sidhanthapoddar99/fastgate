//! Test files of one target that keep their earlier result, because nothing that they opened
//! changed. A tool that can tell what each test file opens gets a [`Plan`] before it starts, leaves
//! the kept files out, and gives back an [`Opened`].

mod recorded;

use crate::case::{CaseId, CaseResult, Replay, Reported};
use fastgate_cache::ordinary::{Group, Passed, PassedCase};
pub(crate) use recorded::Recorded;
use std::collections::BTreeMap;

/// The one group of tests of a tool that runs its test files in one process.
pub(crate) const FILES: Group<'_> = Group {
    name: "",
    identity: "",
};

/// What a tool leaves out of the target's run, and where its record starts.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The checkout's top. Every path of a record is relative to it.
    pub root: String,
    /// The project's folder in it, which the IDs of its cases start at. Empty for the top.
    pub prefix: String,
    /// The test files that keep their result.
    pub kept: BTreeMap<String, Passed>,
    /// Why none does.
    pub why: Option<String>,
}

/// What came of a target's test files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Opened {
    /// The ones that did not run, with the result they kept.
    pub kept: BTreeMap<String, Passed>,
    /// How many run every time, because no record can hold all that they read.
    pub always: usize,
    /// Why no test file kept its result, or why none can in the next run.
    pub why: Option<String>,
    /// What each test file opened, when the tool ended its record.
    pub(crate) recorded: Option<Recorded>,
    /// The cases that ran, also the skipped ones, by test file.
    pub(crate) ran: BTreeMap<String, Vec<CaseResult>>,
}

impl Plan {
    /// The IDs of the cases in `file` start with this. `None` for one outside the project.
    fn own<'f>(&self, file: &'f str) -> Option<&'f str> {
        if self.prefix.is_empty() {
            return Some(file);
        }
        file.strip_prefix(&self.prefix)?.strip_prefix('/')
    }

    /// Whether the case `id` lies in `file`.
    fn holds(&self, file: &str, id: &CaseId) -> bool {
        let rest = self.own(file).and_then(|own| id.0.strip_prefix(own));
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    }

    /// Joins the kept results with `ran`, the cases that the tool reported, and `record`, what its
    /// recorder wrote or why there is nothing. Gives the rows of the kept files too. A file that the
    /// tool ran all the same has the fresh result.
    pub fn join(
        &self,
        ran: &[CaseResult],
        record: Result<String, String>,
    ) -> (Opened, Vec<CaseResult>) {
        let recorded = record.and_then(|text| {
            let read = Recorded::parse(&text);
            read.map_err(|why| format!("the record of the opened files is broken: {why}"))
        });
        let mut opened = Opened::default();
        for (file, passed) in &self.kept {
            if !ran.iter().any(|row| self.holds(file, &row.id)) {
                opened.kept.insert(file.clone(), passed.clone());
            }
        }
        let rows = opened.kept.values().flat_map(|file| &file.cases);
        let rows = rows.map(row).collect();
        let none = || self.why.clone().filter(|_| self.kept.is_empty());
        match recorded {
            Err(why) => opened.why = Some(why),
            Ok(recorded) => {
                opened.why = recorded.refusal().or_else(none);
                opened.always = recorded.always();
                for row in ran {
                    // A space can lie in a file's name, so the longest one that fits is meant.
                    let fits = recorded.files().filter(|file| self.holds(file, &row.id));
                    if let Some(file) = fits.max_by_key(|file| file.len()) {
                        let rows = opened.ran.entry(file.to_owned()).or_default();
                        rows.push(row.clone());
                    }
                }
                opened.recorded = Some(recorded);
            }
        }
        (opened, rows)
    }
}

impl Opened {
    /// For a target whose tool records nothing, because of `why`.
    pub fn off(why: String) -> Self {
        Self {
            why: Some(why),
            ..Self::default()
        }
    }

    /// Adds what came of `part`, for the report of the target that it is a part of.
    pub(crate) fn add(&mut self, part: &str, other: Self) {
        let kept = other.kept.into_iter();
        let kept = kept.map(|(file, passed)| (crate::session::case_name(part, &file), passed));
        self.kept.extend(kept);
        self.always += other.always;
        let why = other.why.map(|why| format!("`{part}`: {why}"));
        self.why = self.why.take().or(why);
    }
}

fn row(case: &PassedCase) -> CaseResult {
    let reported = match case.skipped {
        true => Reported::Skipped,
        false => Reported::Passed,
    };
    let mut row = CaseResult::new(CaseId(case.id.clone()), reported, case.took);
    row.retries = Some(0);
    row.replayed = Replay::Kept;
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn plan(prefix: &str, kept: &[(&str, &[&str])]) -> Plan {
        let file = |(file, ids): &(&str, &[&str])| {
            let case = |id: &&str| PassedCase {
                id: (*id).into(),
                skipped: id.ends_with("later"),
                took: Some(Duration::from_millis(7)),
            };
            let passed = Passed {
                origin: "r1".into(),
                saved: SystemTime::UNIX_EPOCH,
                cases: ids.iter().map(case).collect(),
            };
            ((*file).to_owned(), passed)
        };
        Plan {
            root: String::new(),
            prefix: prefix.into(),
            kept: kept.iter().map(file).collect(),
            why: None,
        }
    }

    fn ran(id: &str) -> CaseResult {
        CaseResult::new(CaseId(id.into()), Reported::Passed, None)
    }

    fn record(files: &[&str]) -> Result<String, String> {
        let tests = files.iter().map(|file| (file, serde_json::json!({})));
        let tests: BTreeMap<_, _> = tests.collect();
        Ok(serde_json::json!({"v": 1, "why": null, "shared": {}, "tests": tests}).to_string())
    }

    #[test]
    fn a_kept_file_gives_its_cases_unless_the_tool_ran_it() {
        let kept: &[(&str, &[&str])] = &[
            ("app/a.test.js", &["a.test.js one", "a.test.js later"]),
            ("app/b.test.js", &["b.test.js two"]),
        ];
        let plan = plan("app", kept);
        let (opened, rows) = plan.join(&[ran("b.test.js two")], record(&["app/b.test.js"]));
        assert_eq!(opened.kept.keys().collect::<Vec<_>>(), ["app/a.test.js"]);
        assert_eq!(rows.len(), 2);
        let replayed = |row: &CaseResult| row.replayed == Replay::Kept && row.retries == Some(0);
        assert!(rows.iter().all(replayed));
        assert_eq!(rows[1].reported, Reported::Skipped);
        assert_eq!(opened.ran["app/b.test.js"].len(), 1);
        assert_eq!(opened.why, None);
    }

    #[test]
    fn a_case_belongs_to_the_longest_file_name_that_its_id_starts_with() {
        let files = ["a.js", "a.js b.js", "a.jsx"];
        let rows = [ran("a.js b.js works"), ran("a.jsx works")];
        let (opened, _) = plan("", &[]).join(&rows, record(&files));
        assert_eq!(
            opened.ran.keys().collect::<Vec<_>>(),
            ["a.js b.js", "a.jsx"]
        );
    }

    #[test]
    fn a_record_that_is_not_whole_says_why_and_proves_nothing() {
        for (text, says) in [
            (Err("the recorder did not end".into()), "did not end"),
            (Ok("{".into()), "broken"),
            (
                Ok(r#"{"v":2,"shared":{},"tests":{}}"#.into()),
                "another version",
            ),
            (
                Ok(r#"{"v":1,"why":"it broke","shared":{},"tests":{}}"#.into()),
                "it broke",
            ),
        ] {
            let (opened, _) = plan("", &[]).join(&[ran("a.js x")], text);
            let why = opened.why.unwrap();
            assert!(why.contains(says), "{why}");
            assert!(opened.ran.is_empty());
        }
    }
}
