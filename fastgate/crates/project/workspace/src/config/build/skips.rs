//! `[[skip]]` resolved: each entry goes to the one target that its case is in, and only to a
//! runner that can leave out exactly that case.

use super::resolve::location;
use super::runs::{Run, RunKind, SuiteTool};
use crate::config::de::Sourced;
use crate::config::keys::project::{ProjectFile, TargetDef};
use crate::config::keys::skip::{EndDate, SkipDef};
use crate::config::keys::target::Runner;
use fastgate_diag::{Diagnostic, Location, codes};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How the ID of a Rust doctest begins.
const DOCTEST: &str = "rustdoc/";

/// One case of a target that the project's skip list names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skip {
    pub entry: SkipEntry,
    /// Whether the entry's day has come, so the case runs again.
    pub over: bool,
    pub source: Location,
}

/// What a person reads of a skipped case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkipEntry {
    /// The case's whole ID.
    pub case: String,
    pub reason: String,
    /// The day from which the case runs again, as `YYYY-MM-DD` in UTC.
    pub until: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

/// Gives each `[[skip]]` of `file` to its target's run, as it stands on the day `today`. With no
/// day to compare with, every entry is over, because then nothing says that a case may stay out.
pub(super) fn apply(
    file: &ProjectFile,
    today: Option<EndDate>,
    runs: &mut BTreeMap<String, Run>,
    faults: &mut Vec<Diagnostic>,
) {
    for skip in &file.skip {
        let def = &skip.value;
        for text in [&def.case, &def.reason] {
            if text.value.trim().is_empty() {
                faults.push(text.diagnostic(&codes::config::BAD_VALUE, "must not be empty"));
            }
        }
        let Some(name) = target_of(file, skip, faults) else {
            continue;
        };
        // A target with a fault of its own has no run, and that fault is reported already.
        let Some(run) = runs.get_mut(name) else {
            continue;
        };
        if let Some(why) = inexact(run, &def.case.value) {
            let why = format!(
                "fastgate cannot leave out exactly the case `{}` of target `{name}`: {why}",
                def.case.value
            );
            faults.push(skip.diagnostic(&codes::config::SKIP_NOT_EXACT, why));
            continue;
        }
        if run
            .skips
            .iter()
            .any(|known| known.entry.case == def.case.value)
        {
            let why = format!("`{}` of target `{name}` is skipped twice", def.case.value);
            faults.push(def.case.diagnostic(&codes::config::BAD_VALUE, why));
            continue;
        }
        run.skips.push(Skip {
            entry: SkipEntry {
                case: def.case.value.clone(),
                reason: def.reason.value.clone(),
                until: def.until.value.to_string(),
                owner: def.owner.as_ref().map(|owner| owner.value.clone()),
            },
            over: today.is_none_or(|today| def.until.value <= today),
            source: location(skip, faults),
        });
    }
}

/// One warning for each entry whose day has come, in the order of their targets.
pub(in crate::config) fn over(runs: &BTreeMap<String, Run>) -> Vec<Diagnostic> {
    let skips = runs
        .iter()
        .flat_map(|(name, run)| run.skips.iter().map(move |skip| (name, skip)));
    skips
        .filter(|(_, skip)| skip.over)
        .map(|(name, skip)| {
            let SkipEntry { case, until, .. } = &skip.entry;
            let why = format!(
                "`{case}` of target `{name}` runs again, because its skip was until {until}"
            );
            Diagnostic::warning(&codes::config::SKIP_OVER, why).at(skip.source.clone())
        })
        .collect()
}

/// The target an entry names, or the project's only test target when it names none.
fn target_of<'a>(
    file: &'a ProjectFile,
    skip: &'a Sourced<SkipDef>,
    faults: &mut Vec<Diagnostic>,
) -> Option<&'a str> {
    let Some(name) = &skip.value.target else {
        let tests = |(_, target): &(&String, &Sourced<TargetDef>)| {
            let runner = target.value.runner;
            runner.tool().is_none() && runner != Runner::Parts
        };
        let mut names = file.target.iter().filter(tests).map(|(name, _)| name);
        let (first, more) = (names.next(), names.count());
        if more == 0 && first.is_some() {
            return first.map(String::as_str);
        }
        let why = match first {
            Some(_) => format!(
                "the project has {} test targets, so say which one holds the case",
                more + 1
            ),
            None => "the project has no test target that could hold the case".to_owned(),
        };
        faults.push(skip.child_diagnostic("target", &codes::config::MISSING_KEY, why));
        return None;
    };
    let why = match file
        .target
        .get(&name.value)
        .map(|target| target.value.runner)
    {
        None => "names no target",
        Some(Runner::Parts) => "runs other targets; name the one that holds the case",
        Some(runner) if runner.tool().is_some() => "is a check with no test case",
        Some(_) => return Some(&name.value),
    };
    let why = format!("`{}` {why}", name.value);
    faults.push(name.diagnostic(&codes::config::BAD_VALUE, why));
    None
}

/// Why the runner cannot leave out `case` and no other, or `None` when it can.
fn inexact(run: &Run, case: &str) -> Option<&'static str> {
    match &run.kind {
        RunKind::Rust(_) if case.starts_with(DOCTEST) => {
            Some("`rust` hands a doctest to rustdoc, which chooses by a part of the name")
        }
        RunKind::Rust(_) | RunKind::PerFile(_) => None,
        RunKind::Command { .. } => Some(
            "`command` starts the whole suite; only `per-file` has cases that fastgate chooses",
        ),
        RunKind::Go(_) => Some("`go` leaves a name out of every package at once"),
        RunKind::Suite(suite) => match suite.tool {
            SuiteTool::Pytest { .. } | SuiteTool::Cmake { .. } => None,
            SuiteTool::Vitest { .. } => {
                Some("`vitest` chooses cases by a pattern over their names")
            }
            SuiteTool::Jest => Some("`jest` chooses cases by a pattern over their names"),
            SuiteTool::Bun { .. } => Some("`bun` chooses cases by a pattern over their names"),
            SuiteTool::Dotnet { .. } => {
                Some("`dotnet` has no filter that tells the data rows of one test apart")
            }
            SuiteTool::Unity { .. } => Some("`unity` chooses cases by name alone"),
        },
        RunKind::Parts(_) => Some("`parts` runs other targets"),
    }
}

impl Run {
    /// The cases this run leaves out today.
    pub fn left_out(&self) -> impl Iterator<Item = &SkipEntry> {
        self.skips
            .iter()
            .filter(|skip| !skip.over)
            .map(|skip| &skip.entry)
    }
}

#[cfg(test)]
mod tests {
    use crate::config::{Find, LoadOptions, load};
    use fastgate_diag::Diagnostic;

    const PYTEST: &str = "[target.py]\nboundary='suite'\nrunner = \"pytest\"\n";

    fn loaded(text: &str) -> Result<crate::config::Loaded, Vec<Diagnostic>> {
        let dir = tempfile::tempdir().expect("project");
        let file = dir.path().join("fastgate.toml");
        let text = format!("[boundary.suite]\npaths=['t/**']\n{text}");
        crate::config::migrate::write_test_project(&file, text).expect("config");
        load(&LoadOptions::files_only(Find::File(file)))
    }

    fn fault(text: &str) -> (&'static str, String) {
        let faults = loaded(text).expect_err("a fault");
        assert_eq!(faults.len(), 1, "{faults:#?}");
        (faults[0].code.id, faults[0].cause.clone())
    }

    fn skip(target: &str, until: &str) -> String {
        format!("[[skip]]\ncase = \"t/a.py test_x\"\n{target}reason = \"slow\"\nuntil = {until}\n")
    }

    #[test]
    fn an_entry_holds_until_its_day_and_is_over_from_then_on() {
        for (until, over) in [
            ("2000-01-01", true),
            ("\"2000-01-01\"", true),
            ("9999-12-31", false),
            ("\"9999-12-31\"", false),
        ] {
            let config = loaded(&format!("{}{PYTEST}", skip("", until))).expect("loads");
            let run = &config.config.runs["py"];
            assert_eq!(run.skips[0].over, over, "{until}");
            assert_eq!(run.left_out().count(), usize::from(!over), "{until}");
            assert_eq!(run.skips[0].entry.until, until.trim_matches('"'));
        }
    }

    #[test]
    fn an_entry_needs_a_reason_a_day_and_one_target() {
        let (code, _) = fault(&format!(
            "[[skip]]\ncase = \"a b\"\nreason = \"r\"\n{PYTEST}"
        ));
        assert_eq!(code, "FG2012", "no day");
        let (code, _) = fault(&format!(
            "[[skip]]\ncase = \"a b\"\nuntil = 2099-01-01\n{PYTEST}"
        ));
        assert_eq!(code, "FG2012", "no reason");
        let (code, why) = fault(&format!("{}{PYTEST}", skip("", "\"2027-02-30\"")));
        assert_eq!(code, "FG2013", "{why}");
        let blank = skip("", "2099-01-01").replace("slow", " ");
        assert_eq!(fault(&format!("{blank}{PYTEST}")).0, "FG2013");
        let two = format!("{PYTEST}[target.other]\nboundary='suite'\nrunner = \"pytest\"\n");
        let (code, why) = fault(&format!("{}{two}", skip("", "2099-01-01")));
        assert_eq!(code, "FG2012");
        assert!(why.contains("2 test targets"), "{why}");
        let named = skip("target = \"py\"\n", "2099-01-01");
        assert!(loaded(&format!("{named}{two}")).is_ok());
        assert_eq!(fault(&format!("{named}{named}{two}")).0, "FG2013", "twice");
        let unknown = skip("target = \"nope\"\n", "2099-01-01");
        assert_eq!(fault(&format!("{unknown}{two}")).0, "FG2013");
    }

    #[test]
    fn a_runner_that_cannot_leave_out_one_case_refuses_and_is_named() {
        let entry = skip("", "2099-01-01");
        for (name, more) in [
            ("command", "command = [\"true\"]\n"),
            ("go", ""),
            ("vitest", ""),
            ("jest", ""),
            ("bun", ""),
            ("dotnet", ""),
        ] {
            let (code, why) = fault(&format!(
                "{entry}[target.t]\nboundary='suite'\nrunner = \"{name}\"\n{more}"
            ));
            assert_eq!(code, "FG2041", "{name}");
            assert!(why.contains(&format!("`{name}`")), "{why}");
        }
        let doctest = entry.replace("t/a.py", "rustdoc/shop");
        let (code, why) = fault(&format!(
            "{doctest}[target.t]\nboundary='suite'\nrunner = \"rust\"\n"
        ));
        assert_eq!(code, "FG2041");
        assert!(why.contains("rustdoc"), "{why}");
        for (name, more) in [
            ("rust", ""),
            ("cmake", ""),
            (
                "command",
                "per-file = { files = [\"t/*.sh\"], command = [\"sh\", \"{file}\"] }\n",
            ),
        ] {
            let text = format!("{entry}[target.t]\nboundary='suite'\nrunner = \"{name}\"\n{more}");
            let config = loaded(&text).unwrap_or_else(|why| panic!("{name}: {why:#?}"));
            assert_eq!(config.config.runs["t"].left_out().count(), 1, "{name}");
        }
    }
}
