//! The project's list of skips resolved: each entry goes to the one target that its case is in, and
//! only to a runner that can leave out exactly that case.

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

/// Gives each skip of `file` to its target's run, as it stands on the day `today`. With no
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
            let warning = Diagnostic::warning(&codes::config::SKIP_OVER, why);
            warning
                .about(format!("{name}, {case}"))
                .at(skip.source.clone())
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
    use crate::config::{Find, LoadOptions, Loaded, load, test_project};
    use fastgate_diag::Diagnostic;

    /// The boundary's only tests are those of pytest.
    const PYTEST: &str = "language: python\ntest: { unit: {} }\n";
    const TWO: &str =
        "language: python\ntest: { unit: { files: [t/a/**] }, other: { files: [t/b/**] } }\n";

    /// A project with these skips and the boundary `suite`, whose folder `t` has tests of each
    /// language.
    fn loaded(skips: &str, suite: &str) -> Result<Loaded, Vec<Diagnostic>> {
        let dir = tempfile::tempdir().expect("project");
        for file in [
            "t/a/test_a.py",
            "t/b/test_b.py",
            "t/a/a.test.ts",
            "t/a/a.sh",
        ] {
            let file = dir.path().join(file);
            std::fs::create_dir_all(file.parent().expect("a folder")).expect("the folder");
            std::fs::write(file, "").expect("a test file");
        }
        let suite = format!("paths: [t/**]\nlint: false\nformat: false\ntypecheck: false\n{suite}");
        let files = [("skip.yaml", skips), ("boundaries/suite.yaml", &suite)];
        test_project::write(dir.path(), &files);
        load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
    }

    fn fault(skips: &str, suite: &str) -> (&'static str, String) {
        let faults = loaded(skips, suite).expect_err("a fault");
        assert_eq!(faults.len(), 1, "{faults:#?}");
        (faults[0].code.id, faults[0].cause.clone())
    }

    /// One entry until `until`, with `more` beside it.
    fn skip(more: &str, until: &str) -> String {
        format!("- {{ case: t/a.py test_x, {more}reason: slow, until: {until} }}\n")
    }

    #[test]
    fn an_entry_holds_until_its_day_and_is_over_from_then_on() {
        for (until, over) in [
            ("2000-01-01", true),
            ("'2000-01-01'", true),
            ("9999-12-31", false),
            ("'9999-12-31'", false),
        ] {
            let config = loaded(&skip("", until), PYTEST).expect("loads");
            let run = &config.config.runs["suite.unit"];
            assert_eq!(run.skips[0].over, over, "{until}");
            assert_eq!(run.left_out().count(), usize::from(!over), "{until}");
            assert_eq!(run.skips[0].entry.until, until.trim_matches('\''));
        }
    }

    #[test]
    fn an_entry_needs_a_reason_a_day_and_one_check() {
        let (code, _) = fault("- { case: a b, reason: r }\n", PYTEST);
        assert_eq!(code, "FG2012", "no day");
        let (code, _) = fault("- { case: a b, until: 2099-01-01 }\n", PYTEST);
        assert_eq!(code, "FG2012", "no reason");
        let (code, why) = fault(&skip("", "2027-02-30"), PYTEST);
        assert_eq!(code, "FG2013", "{why}");
        let blank = skip("", "2099-01-01").replace("slow", "' '");
        assert_eq!(fault(&blank, PYTEST).0, "FG2013");
        let (code, why) = fault(&skip("", "2099-01-01"), TWO);
        assert_eq!(code, "FG2012");
        assert!(why.contains("2 test targets"), "{why}");
        let named = skip("check: suite.unit, ", "2099-01-01");
        assert!(loaded(&named, TWO).is_ok());
        assert_eq!(fault(&named.repeat(2), TWO).0, "FG2013", "twice");
        let unknown = skip("check: nope, ", "2099-01-01");
        assert_eq!(fault(&unknown, TWO).0, "FG2013");
    }

    #[test]
    fn a_tool_that_cannot_leave_out_one_case_refuses_and_is_named() {
        let entry = skip("", "2099-01-01");
        let web = |tool: &str| format!("language: typescript\ntest: {{ t: {{ tool: {tool} }} }}\n");
        for (tool, suite) in [
            (
                "command",
                "custom: { t: { type: test, run: [look] } }\n".to_owned(),
            ),
            ("go", "language: go\ntest: { t: {} }\n".to_owned()),
            ("vitest", web("vitest")),
            ("jest", web("jest")),
            ("bun", web("bun")),
            ("dotnet", "language: csharp\ntest: { t: {} }\n".to_owned()),
        ] {
            let (code, why) = fault(&entry, &suite);
            assert_eq!(code, "FG2041", "{tool}");
            assert!(why.contains(&format!("`{tool}`")), "{why}");
        }
        let rust = "language: rust\ntest: { t: { packages: [shop] } }\n";
        let doctest = entry.replace("t/a.py", "rustdoc/shop");
        let (code, why) = fault(&doctest, rust);
        assert_eq!(code, "FG2041");
        assert!(why.contains("rustdoc"), "{why}");
        let each = "custom: { t: { type: test, run: [sh, '{file}'], each: ['t/a/*.sh'] } }\n";
        for suite in [rust, "language: c\ntest: { t: {} }\n", each] {
            let config = loaded(&entry, suite).unwrap_or_else(|why| panic!("{suite}: {why:#?}"));
            assert_eq!(
                config.config.runs["suite.t"].left_out().count(),
                1,
                "{suite}"
            );
        }
    }
}
