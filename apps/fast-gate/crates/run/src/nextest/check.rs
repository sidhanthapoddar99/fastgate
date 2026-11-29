//! What `fast-gate check` verifies in a project's `.config/nextest.toml`. A project's settings beat
//! fast-gate's tool config, so the project file may not take fast-gate's profile, let a slow case
//! pass, or lift the hard cap of three times a target's budget; and wrapper scripts need the
//! project's own `experimental` line, because nextest refuses experimental features from a tool
//! config.

use super::args::PROFILE;
use fast_gate_config::{Run, RunKind};
use fast_gate_diag::{Diagnostic, Location, codes::run as code};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use toml::Value;

/// The nextest config that applies to `manifest`: the first `.config/nextest.toml` in the
/// manifest's folder or above it, up to the project root.
pub fn config_for(root: &Path, manifest: &str) -> Option<PathBuf> {
    let start = root.join(manifest);
    let mut dir = start.parent()?;
    loop {
        let candidate = dir.join(".config/nextest.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        if dir == root {
            return None;
        }
        dir = dir.parent()?;
    }
}

/// Every fault in the nextest configs the project's nextest targets use. A config shared by several
/// targets is checked once, against the smallest budget among them, because its cap must hold for
/// each.
pub fn targets(root: &Path, runs: &BTreeMap<String, Run>) -> Vec<Diagnostic> {
    let mut configs: BTreeMap<PathBuf, Option<Duration>> = BTreeMap::new();
    for run in runs.values() {
        let RunKind::Nextest(n) = &run.kind else {
            continue;
        };
        if let Some(path) = config_for(root, &n.manifest) {
            let least = configs.entry(path).or_insert(run.budget);
            *least = match (*least, run.budget) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
    }
    configs
        .iter()
        .flat_map(|(path, budget)| check(path, *budget))
        .collect()
}

/// Every fault in the nextest config at `path` for a target with this case budget.
pub fn check(path: &Path, budget: Option<Duration>) -> Vec<Diagnostic> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => return vec![fault(path, format!("it could not be read: {e}"))],
    };
    match toml::from_str::<Value>(&text) {
        Ok(doc) => faults(path, &doc, budget),
        Err(e) => vec![fault(path, format!("it is not valid TOML: {e}"))],
    }
}

/// The faults in a parsed nextest config.
pub fn faults(path: &Path, doc: &Value, budget: Option<Duration>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if doc.get("profile").and_then(|p| p.get(PROFILE)).is_some() {
        out.push(fault(
            path,
            format!("`[profile.{PROFILE}]` is fast-gate's own profile; rename the project's"),
        ));
    }
    let wrappers = doc
        .get("scripts")
        .and_then(|s| s.get("wrapper"))
        .and_then(Value::as_table)
        .is_some_and(|t| !t.is_empty());
    let experimental = doc
        .get("experimental")
        .and_then(Value::as_array)
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some("wrapper-scripts")));
    if wrappers && !experimental {
        out.push(fault(
            path,
            "it declares wrapper scripts but not `experimental = [\"wrapper-scripts\"]`".into(),
        ));
    }
    for (name, profile) in doc
        .get("profile")
        .and_then(Value::as_table)
        .into_iter()
        .flatten()
    {
        let mut timeouts = vec![(format!("profile.{name}"), profile.get("slow-timeout"))];
        for (i, o) in profile
            .get("overrides")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            timeouts.push((
                format!("profile.{name}.overrides[{i}]"),
                o.get("slow-timeout"),
            ));
        }
        for (at, t) in timeouts {
            if let Some(why) =
                t.and_then(|t| undoes(t, budget, name == "default" || at.contains("overrides")))
            {
                out.push(fault(path, format!("`{at}.slow-timeout` {why}")));
            }
        }
    }
    out
}

/// Why a `slow-timeout` undoes a budget, if it does. `binding` says whether the setting reaches
/// fast-gate's profile, which inherits `default` and takes every override.
fn undoes(t: &Value, budget: Option<Duration>, binding: bool) -> Option<String> {
    if t.get("on-timeout").and_then(Value::as_str) == Some("pass") {
        return Some("sets `on-timeout = \"pass\"`, which lets a slow case pass".into());
    }
    let budget = budget.filter(|_| binding)?;
    let cap = budget * 3;
    let period = t
        .as_str()
        .or_else(|| t.get("period").and_then(Value::as_str))?;
    let terminate = t.get("terminate-after").and_then(Value::as_integer);
    let Some(after) = terminate else {
        return Some(format!(
            "has no `terminate-after`, so it lifts the hard cap of {}s (three budgets)",
            cap.as_secs_f64()
        ));
    };
    let period = parse_period(period)?;
    let total = period * u32::try_from(after).unwrap_or(u32::MAX);
    (total > cap).then(|| {
        format!(
            "stops a case after {}s, past the hard cap of {}s (three budgets)",
            total.as_secs_f64(),
            cap.as_secs_f64()
        )
    })
}

/// A nextest duration such as `60s`, `1m` or `500ms`.
fn parse_period(text: &str) -> Option<Duration> {
    let t = text.trim();
    let (num, unit) = t.split_at(t.find(|c: char| !c.is_ascii_digit())?);
    let n: u64 = num.parse().ok()?;
    match unit.trim() {
        "ms" => Some(Duration::from_millis(n)),
        "s" | "sec" | "secs" => Some(Duration::from_secs(n)),
        "m" | "min" | "mins" => Some(Duration::from_secs(n * 60)),
        "h" => Some(Duration::from_secs(n * 3600)),
        _ => None,
    }
}

fn fault(path: &Path, cause: String) -> Diagnostic {
    Diagnostic::error(
        &code::NEXTEST_CONFIG,
        format!("{}: {cause}", path.display()),
    )
    .at(Location::file(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> Vec<String> {
        let doc: Value = toml::from_str(text).expect("toml");
        faults(Path::new("n.toml"), &doc, Some(Duration::from_secs(30)))
            .into_iter()
            .map(|d| d.cause)
            .collect()
    }

    #[test]
    fn a_project_config_that_keeps_the_budget_passes() {
        let ok = r#"
experimental = ["wrapper-scripts"]
[scripts.wrapper.db]
command = "fast-gate wrap-db"
[profile.default]
slow-timeout = { period = "30s", terminate-after = 3 }
[profile.ci]
slow-timeout = "10m"
"#;
        assert!(run(ok).is_empty(), "{:?}", run(ok));
    }

    #[test]
    fn each_way_to_undo_a_budget_is_refused() {
        assert_eq!(run("[profile.default]\nslow-timeout = \"60s\"\n").len(), 1);
        assert_eq!(
            run("[profile.default]\nslow-timeout = { period = \"60s\", terminate-after = 2 }\n")
                .len(),
            1
        );
        assert_eq!(
            run("[[profile.ci.overrides]]\nfilter = \"all()\"\nslow-timeout = { period = \"1s\", on-timeout = \"pass\" }\n").len(),
            1
        );
        assert_eq!(run("[profile.fast-gate]\nretries = 2\n").len(), 1);
        assert_eq!(run("[scripts.wrapper.db]\ncommand = \"x\"\n").len(), 1);
    }

    fn nextest(manifest: &str, secs: u64) -> Run {
        Run {
            kind: RunKind::Nextest(fast_gate_config::Nextest {
                manifest: manifest.into(),
                packages: Vec::new(),
                features: Vec::new(),
                filter: None,
                run_ignored: fast_gate_config::project::RunIgnored::Default,
                target_dir: None,
            }),
            wrap: Vec::new(),
            env: BTreeMap::new(),
            budget: Some(Duration::from_secs(secs)),
            needs: Vec::new(),
            timeout: fast_gate_config::DEFAULT_TIMEOUT,
        }
    }

    #[test]
    fn a_shared_config_is_checked_once_against_the_smallest_budget() {
        let root = tempfile::tempdir().expect("temp");
        std::fs::create_dir_all(root.path().join(".config")).expect("mkdir");
        std::fs::create_dir_all(root.path().join("a")).expect("mkdir");
        std::fs::write(
            root.path().join(".config/nextest.toml"),
            "[profile.default]\nslow-timeout = { period = \"20s\", terminate-after = 3 }\n",
        )
        .expect("write");
        let wide = BTreeMap::from([("w".to_owned(), nextest("a/Cargo.toml", 30))]);
        assert!(targets(root.path(), &wide).is_empty());
        let mut both = wide;
        both.insert("n".into(), nextest("Cargo.toml", 10));
        assert_eq!(targets(root.path(), &both).len(), 1, "60s is over 3 × 10s");
    }
}
