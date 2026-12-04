//! Check that an outer ladder's mandatory jobs match the verified native plan.

use super::{
    plan::{Mode, Selection},
    supervisor::fault,
};
use crate::frame::spec::Failure;
use clap::{Arg, ArgAction, ArgMatches, builder::ValueParser};
use fastgate_config::{Loaded, Nextest, Run, RunKind};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct TestContract {
    name: String,
    launch: Launch,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "runner", deny_unknown_fields, rename_all = "kebab-case")]
enum Launch {
    Rust { cwd: PathBuf, manifest: PathBuf },
    Command { argv: Vec<String> },
}

pub(super) fn args() -> [Arg; 2] {
    [
        Arg::new("require-test-target")
            .long("require-test-target")
            .value_name("JSON_CONTRACT")
            .value_parser(ValueParser::new(test_contract))
            .action(ArgAction::Append)
            .help("Require the named runnable test with the supplied exact runner contract"),
        Arg::new("require-check-hook")
            .long("require-check-hook")
            .value_name("JSON_ARGV")
            .value_parser(ValueParser::new(hook_argv))
            .conflicts_with_all(["test-target", "test-all"])
            .help("Require the repository check to use this exact argument vector"),
    ]
}

fn test_contract(text: &str) -> Result<TestContract, String> {
    serde_json::from_str(text).map_err(|error| error.to_string())
}

fn hook_argv(text: &str) -> Result<Vec<String>, String> {
    let words: Vec<String> = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if words.first().is_none_or(String::is_empty) {
        return Err("the repository check needs a program".into());
    }
    Ok(words)
}

pub(super) fn configure_fresh(args: &ArgMatches, loaded: &mut Loaded) {
    for contract in args
        .get_many::<TestContract>("require-test-target")
        .into_iter()
        .flatten()
    {
        if matches!(contract.launch, Launch::Command { .. }) {
            loaded.require_fresh_test_for_invocation(contract.name.clone());
        }
    }
}

pub(super) fn verify(
    args: &ArgMatches,
    mode: &Mode<'_>,
    landing: bool,
    selection: &Selection,
) -> Result<(), Failure> {
    let check = &selection.inputs.loaded.project.gate_check;
    if let Some(expected) = args.get_one::<Vec<String>>("require-check-hook")
        && !check.as_ref().is_some_and(|hook| &hook.value == expected)
    {
        return Err(fault(
            "the gate config does not contain the required repository check",
        ));
    }
    if let Some(contracts) = args.get_many::<TestContract>("require-test-target") {
        // A command target remains mandatory when its case policy is smoke.
        let must_run = landing || mode.test_only() || matches!(mode, Mode::All);
        let parity = crate::commands::land::presubmit::requires_parity(&selection.inputs.loaded)?;
        for contract in contracts {
            verify_test(
                selection,
                contract,
                must_run
                    && (parity || contract.name != "parity")
                    && crate::commands::land::presubmit::includes_test(
                        &selection.inputs.loaded,
                        &contract.name,
                    ),
            )?;
        }
    }
    Ok(())
}

fn verify_test(
    selection: &Selection,
    contract: &TestContract,
    must_run: bool,
) -> Result<(), Failure> {
    let loaded = &selection.inputs.loaded;
    let name = &contract.name;
    let declared = selection
        .inputs
        .automatic_test_names()
        .any(|target| target == name);
    let selected = selection
        .tests
        .as_ref()
        .is_ok_and(|plan| plan.targets.contains(name));
    if !declared || (must_run && !selected) {
        return Err(fault(format!(
            "the native gate is missing required test target `{name}`"
        )));
    }
    if !loaded
        .config
        .runs
        .get(name)
        .is_some_and(|run| contract.launch.matches(&loaded.root, run))
    {
        return Err(fault(format!(
            "the native gate changed the runner of required test target `{name}`"
        )));
    }
    Ok(())
}

impl Launch {
    fn matches(&self, root: &Path, run: &Run) -> bool {
        if !run.wrap.is_empty() || !run.env.is_empty() || !run.needs.is_empty() {
            return false;
        }
        let cwd = run.cwd.as_deref().unwrap_or(root);
        match (self, &run.kind) {
            (Self::Command { argv: expected }, RunKind::Command { argv, junit, .. }) => {
                cwd == root && argv == expected && !junit
            }
            (
                Self::Rust {
                    cwd: expected,
                    manifest,
                },
                RunKind::Nextest(nextest),
            ) => cwd == root.join(expected) && full_rust(nextest, &root.join(manifest)),
            _ => false,
        }
    }
}

fn full_rust(nextest: &Nextest, manifest: &Path) -> bool {
    let build = &nextest.build;
    nextest.embedded
        && nextest.filter.is_none()
        && nextest.run_ignored == Default::default()
        && build.manifest_declared == manifest
        && Path::new(&build.manifest) == manifest
        && build.packages.is_empty()
        && build.features.is_empty()
        && build.target_dir.is_none()
        && build.profile.is_none()
        && build.targets.is_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_config::{Find, LoadOptions, load};

    #[test]
    fn the_repository_suites_match_their_native_contracts() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(4)
            .unwrap();
        let options = LoadOptions::files_only(Find::File(root.join("fastgate.toml")));
        let loaded = load(&options).unwrap();
        for name in ["parity", "gate-queue"] {
            let expected = Launch::Command {
                argv: vec![
                    "bash".into(),
                    format!("scripts/test/{name}.sh"),
                    "--gate-payload".into(),
                ],
            };
            assert!(
                expected.matches(&loaded.root, &loaded.config.runs[name]),
                "{name}"
            );
        }

        let expected = Launch::Rust {
            cwd: "apps/fastgate".into(),
            manifest: "apps/fastgate/Cargo.toml".into(),
        };
        let mut run = loaded.config.runs["fastgate"].clone();
        assert!(expected.matches(&loaded.root, &run));
        let RunKind::Nextest(settings) = &mut run.kind else {
            panic!("expected embedded nextest")
        };
        settings.filter = Some("test(not_all_cases)".into());
        assert!(!expected.matches(&loaded.root, &run));
    }
}
