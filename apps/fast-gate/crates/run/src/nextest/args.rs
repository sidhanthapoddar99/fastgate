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

/// `argv` with its standard output sent to `file` by a shell inside any wrapper, so a wrapper that
/// merges standard error into standard output cannot cut into a long JSON line.
pub fn to_file(file: &Path, argv: Vec<String>) -> Vec<String> {
    let mut a: Vec<String> = ["sh", "-c", "out=$1; shift; exec \"$@\" > \"$out\"", "sh"]
        .map(String::from)
        .to_vec();
    a.push(path(file));
    a.extend(argv);
    a
}

/// `cargo nextest run` from the list step's build, so Cargo is not called a second time. The
/// workspace comes from the Cargo metadata the prepare step saved, so no manifest is given.
pub fn run_command(
    n: &Nextest,
    files: &Files<'_>,
    width: u32,
    only: Option<&[CaseId]>,
) -> Vec<String> {
    let mut a: Vec<String> = ["cargo", "nextest", "run"].map(String::from).to_vec();
    a.extend([
        "--binaries-metadata".into(),
        path(files.binaries),
        "--cargo-metadata".into(),
        path(files.cargo_metadata),
        "--no-fail-fast".into(),
        "--retries".into(),
        "0".into(),
        "--no-tests".into(),
        "fail".into(),
        "--test-threads".into(),
        width.to_string(),
        "--message-format".into(),
        "libtest-json-plus".into(),
    ]);
    a.extend(profile_args(files.tool_config));
    let which = case_args(n);
    a.extend(which[..2].iter().cloned());
    a.extend(["-E".into(), expression(n.filter.as_deref(), only)]);
    a
}

/// The files a run step reads.
pub struct Files<'a> {
    pub binaries: &'a Path,
    pub cargo_metadata: &'a Path,
    pub tool_config: &'a Path,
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

/// The filterset of the run step: the target's filter, and the chosen cases when there are some.
pub fn expression(filter: Option<&str>, only: Option<&[CaseId]>) -> String {
    let base = filter.map_or_else(|| "all()".to_owned(), |f| format!("({f})"));
    match only {
        None => base,
        Some(ids) => {
            let cases: Vec<String> = ids.iter().map(case_expr).collect();
            format!("{base} & ({})", cases.join(" | "))
        }
    }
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
        assert_eq!(
            expression(Some("not test(slow)"), Some(&[id])),
            "(not test(slow)) & ((binary_id(=probe::my_it) & test(=tests::a_b)))"
        );
        assert_eq!(expression(None, None), "all()");
    }

    #[test]
    fn to_file_keeps_standard_error_out_of_the_file() {
        let dir = tempfile::tempdir().expect("temp");
        let file = dir.path().join("out.json");
        let argv = to_file(
            &file,
            ["sh", "-c", "echo err >&2; echo '{\"a\": 1}'"]
                .map(String::from)
                .to_vec(),
        );
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .stderr(std::process::Stdio::piped())
            .output()
            .expect("sh runs");
        assert!(out.status.success());
        assert_eq!(
            std::fs::read_to_string(&file).expect("read"),
            "{\"a\": 1}\n"
        );
        assert_eq!(String::from_utf8_lossy(&out.stderr), "err\n");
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
