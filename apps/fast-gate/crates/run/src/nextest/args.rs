//! nextest's command lines and fast-gate's tool config. fast-gate's settings go in a tool config
//! under its own profile, `fast-gate`, so the project's `.config/nextest.toml` keeps its own
//! profiles; the tool config is written for each run, beside the run's report.

use crate::case::CaseId;
use crate::contract::Filter;
use fast_gate_config::Nextest;
use fast_gate_config::project::RunIgnored;
use std::path::Path;
use std::time::Duration;

/// The profile fast-gate runs nextest with.
pub const PROFILE: &str = "fast-gate";

/// The two nextest configs of a run: the project's, checked, and fast-gate's tool config.
pub struct Configs<'a> {
    pub project: &'a Path,
    pub tool: &'a Path,
}

/// The variable that turns on nextest's streamed libtest JSON output.
pub const LIBTEST_JSON_ENV: &str = "NEXTEST_EXPERIMENTAL_LIBTEST_JSON";

/// The arguments that pick the cases: the target's filter and its ignored cases. The list step
/// and the run step take the same ones, so they pick the same cases.
pub fn case_args(n: &Nextest) -> Vec<String> {
    let mut a = Vec::new();
    let which = match n.run_ignored {
        RunIgnored::Default => "default",
        RunIgnored::Only => "only",
        RunIgnored::All => "all",
    };
    a.extend(["--run-ignored".into(), which.into()]);
    if let Some(f) = &n.filter {
        a.extend(["-E".into(), f.clone()]);
    }
    a
}

/// The arguments that build: the manifest, packages, features and build folder.
pub fn build_args(n: &Nextest) -> Vec<String> {
    let mut args = crate::cargo_args(&n.build, "--cargo-profile");
    args.extend(crate::cargo_target_args(&n.build.targets));
    args
}

/// `cargo nextest list`: builds the test programs and lists every case with whether the target
/// selects it, in one Cargo call.
pub fn list_command(n: &Nextest, configs: &Configs) -> Vec<String> {
    list_with_inputs(n, configs, build_args(n))
}

pub(super) fn list_with_inputs(n: &Nextest, configs: &Configs, inputs: Vec<String>) -> Vec<String> {
    let mut a: Vec<String> = ["cargo", "nextest", "list", "--message-format", "json"]
        .map(String::from)
        .to_vec();
    a.extend(inputs);
    a.extend(case_args(n));
    a.extend(profile_args(configs));
    a
}

/// `cargo nextest run`, which finds the list step's build fresh and runs the cases the target
/// selects and the name filter takes. `--no-tests fail`, so a run that ran nothing never passes.
pub(crate) fn run_command(
    n: &Nextest,
    configs: &Configs,
    width: u32,
    text: Option<&Filter>,
    schedule: super::Schedule<'_>,
) -> Vec<String> {
    run_with_inputs(n, configs, width, text, schedule, build_args(n))
}

pub(super) fn run_with_inputs(
    n: &Nextest,
    configs: &Configs,
    width: u32,
    text: Option<&Filter>,
    schedule: super::Schedule<'_>,
    inputs: Vec<String>,
) -> Vec<String> {
    let mut a: Vec<String> = ["cargo", "nextest", "run"].map(String::from).to_vec();
    a.extend(inputs);
    a.extend(
        [
            match schedule {
                super::Schedule::FailFast => "--max-fail=1:wait",
                _ => "--no-fail-fast",
            },
            "--retries",
            "0",
            "--no-tests",
            "fail",
            "--test-threads",
            &crate::test_width(n.threads, width).to_string(),
            "--message-format",
            "libtest-json-plus",
        ]
        .map(String::from),
    );
    a.extend(profile_args(configs));
    let which = case_args(n);
    a.extend(which[..2].iter().cloned());
    let expr = expression(n.filter.as_deref(), text);
    a.extend([
        "-E".into(),
        match schedule {
            super::Schedule::Around(cases) => format!("{expr} & ({})", exact_cases(cases)),
            _ => expr,
        },
    ]);
    a
}

fn exact_cases(cases: &[CaseId]) -> String {
    cases
        .iter()
        .map(|id| {
            format!(
                "(binary_id(/\\A{}\\z/) & test(/\\A{}\\z/))",
                regex_escape(id.group().unwrap_or_default()),
                regex_escape(id.name()),
            )
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// The project config by name, so nextest reads the file fast-gate checked, and fast-gate's own.
fn profile_args(c: &Configs) -> Vec<String> {
    vec![
        "--config-file".into(),
        path(c.project),
        "--tool-config-file".into(),
        format!("fast-gate:{}", path(c.tool)),
        "--profile".into(),
        PROFILE.into(),
    ]
}

fn path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// The filterset of the run step: the target's filter, and with a name filter only the cases the
/// driver's rule takes. A text filter matches the test's name only, never `binary_id`, which
/// nextest refuses when it matches no test program. One case names its program too: if that
/// program is gone, nextest refuses the run, and the list then shows the closest cases.
pub fn expression(filter: Option<&str>, text: Option<&Filter>) -> String {
    let base = filter.map_or_else(|| "all()".to_owned(), |f| format!("({f})"));
    match text {
        None => base,
        Some(Filter::Holds(t)) => format!("{base} & test(/{}/)", regex_escape(t)),
        Some(Filter::Case(id)) => {
            let exact = format!("test(/^{}$/)", regex_escape(id.name()));
            match id.group().and_then(literal) {
                Some(binary) => format!("{base} & binary_id(={binary}) & {exact}"),
                None => format!("{base} & {exact}"),
            }
        }
    }
}

/// `text` as a regex that matches it literally, with `/` escaped for the filterset's delimiters.
pub(crate) fn regex_escape(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let meta = "\\.+*?()|[]{}^$/".contains(c);
            meta.then_some('\\').into_iter().chain([c])
        })
        .collect()
}

/// The filterset for every case named like `id`'s test, in any test program, or `None` when the
/// name cannot be written as a literal. The test program is left out, so a program that no longer
/// exists, such as one from another branch's history, cannot make nextest refuse the config.
pub fn priority_expr(id: &CaseId) -> Option<String> {
    let (_, test) = id.0.split_once(' ').unwrap_or(("", &id.0));
    Some(format!("test(={})", literal(test)?))
}

/// `text` as the literal of an `=` matcher, in nextest's string syntax: `\`, `)` and `,` escaped,
/// the only characters there that end or escape the literal. `None` for text nextest would read
/// differently: empty, with spaces at either end, or with a control character.
fn literal(text: &str) -> Option<String> {
    if text.is_empty() || text.trim() != text || text.chars().any(char::is_control) {
        return None;
    }
    Some(
        text.chars()
            .flat_map(|c| {
                let escaped = matches!(c, '\\' | ')' | ',');
                escaped.then_some('\\').into_iter().chain([c])
            })
            .collect(),
    )
}

/// fast-gate's tool config: no retries, no fail-fast, the hard cap of three times the budget,
/// JUnit at this run's own path, and the slowest known cases first.
pub fn tool_config(
    budget: Option<Duration>,
    timeout: Duration,
    junit: &Path,
    priorities: &[(CaseId, i32)],
) -> String {
    let mut t = format!("[profile.{PROFILE}]\nfail-fast = false\nretries = 0\n");
    // Always set, so the project's `[profile.default]` settings never reach fast-gate's profile:
    // three budgets, or with no budget the target's timeout.
    let (period, after) = match budget {
        Some(b) if b.checked_mul(3).is_some_and(|cap| cap <= timeout) => (b, 3),
        Some(_) => (timeout, 1),
        None => (timeout, 1),
    };
    t.push_str(&format!(
        "slow-timeout = {{ period = \"{}ms\", terminate-after = {after} }}\n",
        period.as_millis().max(1)
    ));
    t.push_str(&format!(
        "\n[profile.{PROFILE}.junit]\npath = {}\nstore-success-output = false\nstore-failure-output = true\nreport-skipped = \"ignored\"\n",
        toml_string(&path(junit))
    ));
    for (id, priority) in priorities {
        if let Some(filter) = priority_expr(id) {
            t.push_str(&format!(
                "\n[[profile.{PROFILE}.overrides]]\nfilter = {}\npriority = {priority}\n",
                toml_string(&filter)
            ));
        }
    }
    t
}

fn toml_string(s: &str) -> String {
    let escaped: String = s
        .chars()
        .flat_map(|c| match c {
            '"' => vec!['\\', '"'],
            '\\' => vec!['\\', '\\'],
            c => vec![c],
        })
        .collect();
    format!("\"{escaped}\"")
}

pub(super) fn priority_rejection(
    line: &str,
    root: &std::path::Path,
    path: &std::path::Path,
    count: usize,
) -> bool {
    let Some((_, text)) = line.split_once("for config file `") else {
        return false;
    };
    let Some((named, index)) = text.split_once(
        "` provided by tool `fast-gate`, failed to parse profile.fast-gate.overrides at index ",
    ) else {
        return false;
    };
    let index = index.trim_matches(|c: char| c == ':' || c.is_whitespace());
    super::workspace::normal(&root.join(named)) == path
        && index.parse::<usize>().is_ok_and(|index| index < count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_case_becomes_a_literal_in_nextests_string_syntax() {
        let id = CaseId("foo::bin/foo tests::works".into());
        assert_eq!(priority_expr(&id).as_deref(), Some("test(=tests::works)"));
        assert_eq!(
            expression(None, Some(&Filter::Case(id))),
            "all() & binary_id(=foo::bin/foo) & test(/^tests::works$/)"
        );
        let odd = CaseId("foo::odd call(1),x\\y".into());
        assert_eq!(
            priority_expr(&odd).as_deref(),
            Some("test(=call(1\\)\\,x\\\\y)")
        );
        assert_eq!(priority_expr(&CaseId("p  lead".into())), None);
        assert_eq!(expression(None, None), "all()");
    }

    #[test]
    fn a_name_filter_becomes_a_literal_match_on_the_test_name() {
        assert_eq!(
            expression(Some("not test(slow)"), Some(&Filter::Holds("a.b/c".into()))),
            "(not test(slow)) & test(/a\\.b\\/c/)"
        );
    }

    #[test]
    fn the_tool_config_caps_each_case_at_three_budgets() {
        let none = tool_config(None, Duration::from_secs(600), Path::new("/j"), &[]);
        assert!(
            none.contains("slow-timeout = { period = \"600000ms\", terminate-after = 1 }"),
            "{none}"
        );
        let t = tool_config(
            Some(Duration::from_secs(30)),
            Duration::from_secs(600),
            Path::new("/r/junit.xml"),
            &[(CaseId("b t".into()), 100)],
        );
        assert!(
            t.contains("slow-timeout = { period = \"30000ms\", terminate-after = 3 }"),
            "{t}"
        );
        assert!(t.contains("path = \"/r/junit.xml\""));
        assert!(t.contains("priority = 100"));
        let parsed: toml::Value = toml::from_str(&t).expect("valid TOML");
        assert!(parsed.get("profile").is_some());
    }
}
