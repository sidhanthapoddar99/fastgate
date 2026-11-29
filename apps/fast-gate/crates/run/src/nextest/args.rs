//! nextest's command lines and fast-gate's tool config. fast-gate's settings go in a tool config
//! under its own profile, `fast-gate`, so the project's `.config/nextest.toml` keeps its own
//! profiles; the tool config is written for each run, beside the run's report.

use crate::case::CaseId;
use fast_gate_config::Nextest;
use fast_gate_config::project::RunIgnored;
use std::path::Path;
use std::time::Duration;

/// The profile fast-gate runs nextest with.
pub const PROFILE: &str = "fast-gate";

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
    let mut a = vec!["--manifest-path".into(), n.manifest.clone()];
    for p in &n.packages {
        a.extend(["-p".into(), p.clone()]);
    }
    if !n.features.is_empty() {
        a.extend(["--features".into(), n.features.join(",")]);
    }
    if let Some(dir) = &n.target_dir {
        a.extend(["--target-dir".into(), dir.clone()]);
    }
    a
}

/// `cargo nextest list`: builds the test programs and lists every case with whether the target
/// selects it, in one Cargo call.
pub fn list_command(n: &Nextest, tool_config: &Path) -> Vec<String> {
    let mut a: Vec<String> = ["cargo", "nextest", "list", "--message-format", "json"]
        .map(String::from)
        .to_vec();
    a.extend(build_args(n));
    a.extend(case_args(n));
    a.extend(profile_args(tool_config));
    a
}

/// `cargo nextest run`, which finds the list step's build fresh and runs the cases the target
/// selects and the name filter takes. `--no-tests fail`, so a run that ran nothing never passes.
pub fn run_command(n: &Nextest, tool_config: &Path, width: u32, text: Option<&str>) -> Vec<String> {
    let mut a: Vec<String> = ["cargo", "nextest", "run"].map(String::from).to_vec();
    a.extend(build_args(n));
    a.extend(
        [
            "--no-fail-fast",
            "--retries",
            "0",
            "--no-tests",
            "fail",
            "--test-threads",
            &width.to_string(),
            "--message-format",
            "libtest-json-plus",
        ]
        .map(String::from),
    );
    a.extend(profile_args(tool_config));
    let which = case_args(n);
    a.extend(which[..2].iter().cloned());
    a.extend(["-E".into(), expression(n.filter.as_deref(), text)]);
    a
}

fn profile_args(tool_config: &Path) -> Vec<String> {
    vec![
        "--tool-config-file".into(),
        format!("fast-gate:{}", path(tool_config)),
        "--profile".into(),
        PROFILE.into(),
    ]
}

fn path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// The filterset of the run step: the target's filter, and with a name filter only the cases whose
/// own name holds its text, the rule the driver checks the list with. Not `binary_id`, which
/// nextest refuses when it matches no test program.
pub fn expression(filter: Option<&str>, text: Option<&str>) -> String {
    let base = filter.map_or_else(|| "all()".to_owned(), |f| format!("({f})"));
    match text {
        None => base,
        Some(t) => {
            let holds = format!("/{}/", regex_escape(t));
            format!("{base} & test({holds})")
        }
    }
}

/// `text` as a regex that matches it literally, with `/` escaped for the filterset's delimiters.
fn regex_escape(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let meta = "\\.+*?()|[]{}^$/".contains(c);
            meta.then_some('\\').into_iter().chain([c])
        })
        .collect()
}

/// The filterset for exactly one case.
pub fn case_expr(id: &CaseId) -> String {
    let (binary, test) = id.0.split_once(' ').unwrap_or(("", &id.0));
    format!("(binary_id(={}) & test(={}))", quote(binary), quote(test))
}

/// A filterset matcher's text, wrapped in `/` when it holds a character the DSL reads as syntax.
fn quote(s: &str) -> String {
    if s.chars()
        .any(|c| matches!(c, ' ' | '(' | ')' | '|' | '&' | ',' | '/'))
    {
        let escaped: String = s
            .chars()
            .flat_map(|c| {
                let special = c.is_ascii_punctuation() && c != '_' && c != ':' && c != '-';
                special.then_some('\\').into_iter().chain([c])
            })
            .collect();
        format!("/^{escaped}$/")
    } else {
        s.to_owned()
    }
}

/// fast-gate's tool config: no retries, no fail-fast, the hard cap of three times the budget,
/// JUnit at this run's own path, and the slowest known cases first.
pub fn tool_config(budget: Option<Duration>, junit: &Path, priorities: &[(CaseId, i32)]) -> String {
    let mut t = format!("[profile.{PROFILE}]\nfail-fast = false\nretries = 0\n");
    if let Some(b) = budget {
        t.push_str(&format!(
            "slow-timeout = {{ period = \"{}ms\", terminate-after = 3 }}\n",
            b.as_millis().max(1)
        ));
    }
    t.push_str(&format!(
        "\n[profile.{PROFILE}.junit]\npath = {}\nstore-success-output = false\nstore-failure-output = true\n",
        toml_string(&path(junit))
    ));
    for (id, priority) in priorities {
        t.push_str(&format!(
            "\n[[profile.{PROFILE}.overrides]]\nfilter = {}\npriority = {priority}\n",
            toml_string(&case_expr(id))
        ));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_case_becomes_an_exact_filterset() {
        let id = CaseId("probe::my_it tests::a_b".into());
        assert_eq!(
            case_expr(&id),
            "(binary_id(=probe::my_it) & test(=tests::a_b))"
        );
        let odd = CaseId("p case(1)".into());
        assert_eq!(case_expr(&odd), "(binary_id(=p) & test(=/^case\\(1\\)$/))");
        assert_eq!(expression(None, None), "all()");
    }

    #[test]
    fn a_name_filter_becomes_a_literal_match_on_the_test_name() {
        assert_eq!(
            expression(Some("not test(slow)"), Some("a.b/c")),
            "(not test(slow)) & test(/a\\.b\\/c/)"
        );
    }

    #[test]
    fn the_tool_config_caps_each_case_at_three_budgets() {
        let t = tool_config(
            Some(Duration::from_secs(30)),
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
