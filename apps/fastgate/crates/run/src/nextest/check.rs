//! What fastgate verifies in the nextest config a target reads, `.config/nextest.toml` at its Cargo
//! workspace root, both in `fastgate check` and before `fastgate run` starts the target.
//!
//! fastgate's tool config sets its own profile's `slow-timeout` every run, and nextest takes a
//! profile's own setting over the `default` profile's, so a project's `[profile.default]` base
//! settings never reach fastgate's runs. What does reach them: a `[profile.fastgate]` of the
//! project's, which beats the tool config, and the overrides of `[profile.default]`, which beat
//! every profile's base settings. So the project may not take fastgate's profile, and no default
//! override may let a slow case pass or stop it later than its hard cap. A duration that cannot be
//! read is a fault, because a cap that cannot be proved must not be taken as one that holds.
//! Wrapper scripts need the project's own `experimental` line, because nextest refuses
//! experimental features from a tool config.

use super::args::PROFILE;
use super::{period, workspace};
use fastgate_config::{Run, RunKind};
use fastgate_diag::{Diagnostic, Location, codes::run as code};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use toml::Value;

/// The hard cap of one case of `run`: three budgets, never past the target's timeout. `None` when
/// the target has no budget, so only its timeout bounds a case.
pub fn case_cap(run: &Run) -> Option<Duration> {
    run.budget.map(|b| b.saturating_mul(3).min(run.timeout))
}

/// The workspace settings a test may read, including the path when there are no settings yet.
pub fn config_path(root: &Path, manifest: &str) -> Result<PathBuf, Box<Diagnostic>> {
    workspace::config_path(root, manifest)
        .map(|(path, _)| path)
        .map_err(|why| Box::new(discovery_fault(&root.join(manifest), why)))
}

/// Every fault in the nextest configs the project's nextest targets read. A config shared by
/// several targets is checked once, against the smallest cap among them, because it must hold for
/// each.
pub fn targets(root: &Path, runs: &BTreeMap<String, Run>) -> Vec<Diagnostic> {
    let mut configs: BTreeMap<PathBuf, Option<Duration>> = BTreeMap::new();
    let mut out = Vec::new();
    for run in runs.values() {
        let RunKind::Nextest(n) = &run.kind else {
            continue;
        };
        match workspace::config_for(root, &n.build.manifest) {
            Ok(Some(path)) => {
                let least = configs.entry(path).or_insert(case_cap(run));
                *least = match (*least, case_cap(run)) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
            }
            Ok(None) => {}
            Err(why) => out.push(discovery_fault(&root.join(&n.build.manifest), why)),
        }
    }
    out.extend(configs.iter().flat_map(|(path, cap)| check(path, *cap)));
    out
}

/// The text of the nextest config `run` reads, once it is checked, or the first fault with the
/// rest as notes. `None` when the workspace has no nextest config. nextest is given this text, not
/// the file, so it runs with exactly the settings that were checked.
pub fn for_run(root: &Path, manifest: &str, run: &Run) -> Result<Option<String>, Box<Diagnostic>> {
    let path = workspace::config_for(root, manifest)
        .map_err(|why| Box::new(discovery_fault(&root.join(manifest), why)))?;
    let Some(path) = path else {
        return Ok(None);
    };
    match checked(&path, case_cap(run)) {
        Ok(text) => Ok(Some(text)),
        Err(faults) => {
            let mut faults = faults.into_iter();
            let first = faults
                .next()
                .unwrap_or_else(|| fault(&path, "it was refused".into()));
            Err(Box::new(
                faults.fold(first.next("fastgate check"), |d, f| d.note(f.cause)),
            ))
        }
    }
}

fn discovery_fault(path: &Path, why: workspace::Discovery) -> Diagnostic {
    match why {
        workspace::Discovery::Unreadable(why) => observation(path, why),
        workspace::Discovery::Invalid(why) => fault(path, why),
    }
}

/// Every fault in the nextest config at `path` for a target whose cases stop at `cap`.
pub fn check(path: &Path, cap: Option<Duration>) -> Vec<Diagnostic> {
    checked(path, cap).err().unwrap_or_default()
}

/// The config's text when it has no fault, else every fault.
fn checked(path: &Path, cap: Option<Duration>) -> Result<String, Vec<Diagnostic>> {
    let (text, doc) = workspace::read_toml(path).map_err(|why| vec![discovery_fault(path, why)])?;
    let found = faults(path, &doc, cap);
    if found.is_empty() {
        Ok(text)
    } else {
        Err(found)
    }
}

/// The faults in a parsed nextest config.
pub fn faults(path: &Path, doc: &Value, cap: Option<Duration>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if doc.get("profile").and_then(|p| p.get(PROFILE)).is_some() {
        out.push(fault(
            path,
            format!("`[profile.{PROFILE}]` is fastgate's own profile; rename the project's"),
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
    let overrides = doc
        .get("profile")
        .and_then(|p| p.get("default"))
        .and_then(|d| d.get("overrides"))
        .and_then(Value::as_array);
    for (i, o) in overrides.into_iter().flatten().enumerate() {
        if let Some(why) = o.get("slow-timeout").and_then(|t| undoes(t, cap)) {
            let at = format!("profile.default.overrides[{i}].slow-timeout");
            out.push(fault(path, format!("`{at}` {why}")));
        }
    }
    out
}

/// Why a `slow-timeout` that reaches fastgate's runs undoes the cap, if it does.
fn undoes(t: &Value, cap: Option<Duration>) -> Option<String> {
    if t.get("on-timeout").and_then(Value::as_str) == Some("pass") {
        return Some("sets `on-timeout = \"pass\"`, which lets a slow case pass".into());
    }
    let cap = cap?;
    let secs = cap.as_secs_f64();
    let Some(text) = t
        .as_str()
        .or_else(|| t.get("period").and_then(Value::as_str))
    else {
        return Some("has no `period` that can be read, so the hard cap cannot be proved".into());
    };
    let period = match period::parse(text) {
        Ok(p) => p,
        Err(why) => {
            return Some(format!(
                "cannot be read ({why}), so the hard cap cannot be proved"
            ));
        }
    };
    let Some(after) = t.get("terminate-after") else {
        return Some(format!(
            "has no `terminate-after`, so it lifts the hard cap of {secs}s"
        ));
    };
    let Some(after) = after.as_integer().and_then(|a| u32::try_from(a).ok()) else {
        return Some(
            "has a `terminate-after` that is not a count, so the hard cap cannot be proved".into(),
        );
    };
    let total = period.checked_mul(after).unwrap_or(Duration::MAX);
    (total > cap).then(|| {
        format!(
            "stops a case after {}s, past the hard cap of {secs}s",
            total.as_secs_f64()
        )
    })
}

fn observation(path: &Path, cause: String) -> Diagnostic {
    Diagnostic::error(
        &code::CANNOT_START,
        format!(
            "could not observe nextest configuration at {}: {cause}",
            path.display()
        ),
    )
    .at(Location::file(path))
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
        faults(Path::new("n.toml"), &doc, Some(Duration::from_secs(90)))
            .into_iter()
            .map(|d| d.cause)
            .collect()
    }

    #[test]
    fn a_project_config_that_keeps_the_budget_passes() {
        let ok = r#"
experimental = ["wrapper-scripts"]
[scripts.wrapper.db]
command = "fastgate wrap-db"
[profile.default]
slow-timeout = { period = "30s", terminate-after = 3 }
[profile.ci]
slow-timeout = "10m"
"#;
        assert!(run(ok).is_empty(), "{:?}", run(ok));
    }

    #[test]
    fn each_way_to_undo_the_cap_is_refused() {
        let over = |o: &str| format!("[[profile.default.overrides]]\nfilter = \"all()\"\n{o}\n");
        assert_eq!(
            run(&over("slow-timeout = \"60s\"")).len(),
            1,
            "no terminate-after"
        );
        assert_eq!(
            run(&over(
                "slow-timeout = { period = \"60s\", terminate-after = 2 }"
            ))
            .len(),
            1
        );
        assert_eq!(
            run(&over(
                "slow-timeout = { period = \"2min 30s\", terminate-after = 1 }"
            ))
            .len(),
            1
        );
        assert_eq!(
            run(&over(
                "slow-timeout = { period = \"1s\", on-timeout = \"pass\" }"
            ))
            .len(),
            1
        );
        assert_eq!(run("[profile.fastgate]\nretries = 2\n").len(), 1);
        assert_eq!(run("[scripts.wrapper.db]\ncommand = \"x\"\n").len(), 1);
    }

    #[test]
    fn a_period_that_cannot_be_read_is_refused() {
        let o = "[[profile.default.overrides]]\nfilter = \"all()\"\nslow-timeout = { period = \"1.5s\", terminate-after = 2 }\n";
        let found = run(o);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("cannot be proved"), "{found:?}");
        let ok = "[[profile.default.overrides]]\nfilter = \"all()\"\nslow-timeout = { period = \"1min\", terminate-after = 1 }\n";
        assert!(run(ok).is_empty(), "{:?}", run(ok));
    }

    #[test]
    fn settings_that_never_reach_fastgates_profile_are_left_alone() {
        let ok = "[profile.default]\nslow-timeout = { period = \"60s\", on-timeout = \"pass\" }\n\
                  [[profile.ci.overrides]]\nfilter = \"all()\"\nslow-timeout = \"1h\"\n";
        assert!(run(ok).is_empty(), "{:?}", run(ok));
    }

    fn nextest(manifest: &str, secs: u64) -> Run {
        Run {
            prepare_output: None,
            reader_build_cache: Vec::new(),
            cwd: None,
            kind: RunKind::Nextest(fastgate_config::Nextest {
                embedded: false,
                build: fastgate_config::RustBuild {
                    manifest: manifest.into(),
                    manifest_declared: manifest.into(),
                    packages: Vec::new(),
                    features: Vec::new(),
                    target_dir: None,
                    profile: None,
                    targets: Default::default(),
                },
                filter: None,
                presubmit: None,
                run_ignored: fastgate_config::project::RunIgnored::Default,
                threads: None,
            }),
            wrap: Vec::new(),
            env: BTreeMap::new(),
            budget: Some(Duration::from_secs(secs)),
            needs: Vec::new(),
            timeout: fastgate_config::DEFAULT_TIMEOUT,
        }
    }

    #[test]
    fn readable_nextest_configuration_with_invalid_encoding_is_a_config_error() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("nextest.toml");
        std::fs::write(&path, [0xff]).expect("invalid encoding");
        assert_eq!(fastgate_diag::exit_code(&check(&path, None)), 2);
        std::fs::remove_file(&path).expect("remove fixture config");
        assert_eq!(fastgate_diag::exit_code(&check(&path, None)), 3);
    }

    #[test]
    fn check_reads_the_explicitly_named_workspace_manifest() {
        let dir = tempfile::tempdir().expect("temp");
        let member = dir.path().join("member");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&member).expect("member folder");
        std::fs::create_dir(&workspace).expect("workspace folder");
        std::fs::write(
            member.join("Cargo.toml"),
            "[package]\nname='member'\nworkspace='../workspace'\n",
        )
        .expect("member manifest");
        let root_manifest = workspace.join("Cargo.toml");
        let runs = BTreeMap::from([("rust".into(), nextest("member/Cargo.toml", 2))]);
        std::fs::write(&root_manifest, "[workspace").expect("invalid root manifest");
        let found = targets(dir.path(), &runs);
        assert_eq!(fastgate_diag::exit_code(&found), 2);
        assert!(found[0].cause.contains("workspace/Cargo.toml"));
        std::fs::write(&root_manifest, "[workspace]\n").expect("valid root manifest");
        assert!(targets(dir.path(), &runs).is_empty());
    }

    #[test]
    fn a_malformed_manifest_is_a_config_error_but_an_unreadable_one_is_not_run() {
        let dir = tempfile::tempdir().expect("temp");
        let manifest = dir.path().join("Cargo.toml");
        let run = nextest("Cargo.toml", 2);
        std::fs::write(&manifest, "[package").expect("malformed manifest");
        let invalid = for_run(dir.path(), "Cargo.toml", &run).expect_err("invalid");
        assert_eq!(invalid.exit_code(), 2);
        let runs = BTreeMap::from([("rust".into(), run.clone())]);
        assert_eq!(fastgate_diag::exit_code(&targets(dir.path(), &runs)), 2);
        std::fs::write(&manifest, [0xff]).expect("invalid encoding");
        assert_eq!(fastgate_diag::exit_code(&targets(dir.path(), &runs)), 2);
        std::fs::remove_file(manifest).expect("remove fixture manifest");
        let unreadable = for_run(dir.path(), "Cargo.toml", &run).expect_err("missing manifest");
        assert_eq!(unreadable.exit_code(), 3);
        assert_eq!(fastgate_diag::exit_code(&targets(dir.path(), &runs)), 3);
    }

    #[test]
    fn accepted_large_budgets_never_overflow_the_cap() {
        let mut run = nextest("Cargo.toml", 2);
        run.budget = Some(Duration::MAX);
        assert_eq!(case_cap(&run), Some(run.timeout));
    }

    #[test]
    fn a_shared_config_is_checked_once_against_the_smallest_budget() {
        let root = tempfile::tempdir().expect("temp");
        std::fs::create_dir_all(root.path().join(".config")).expect("mkdir");
        std::fs::create_dir_all(root.path().join("a")).expect("mkdir");
        std::fs::write(root.path().join("Cargo.toml"), "[workspace]\n").expect("write");
        std::fs::write(
            root.path().join("a/Cargo.toml"),
            "[package]\nname = \"a\"\n",
        )
        .expect("write");
        std::fs::write(
            root.path().join(".config/nextest.toml"),
            "[[profile.default.overrides]]\nfilter = \"all()\"\nslow-timeout = { period = \"20s\", terminate-after = 3 }\n",
        )
        .expect("write");
        let wide = BTreeMap::from([("w".to_owned(), nextest("a/Cargo.toml", 30))]);
        assert!(targets(root.path(), &wide).is_empty());
        let mut both = wide;
        both.insert("n".into(), nextest("Cargo.toml", 10));
        assert_eq!(targets(root.path(), &both).len(), 1, "60s is over 3 × 10s");
    }
}
