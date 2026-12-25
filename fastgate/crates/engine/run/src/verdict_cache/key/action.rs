//! What a target runs, as its key holds it: each runner's own words, and the steps and the wrapper
//! around them.

use super::{Built, rust_action_json};
use crate::verdict_cache::around::Inherits;
use fastgate_workspace::config::{
    GoTest, Loaded, PerFile, Run, RunKind, Step, Suite, SuiteTool, de::Sourced,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::{ffi::OsString, path::Path};

/// What the target runs, as its key holds it: the runner's kind, its folder, what stands around it,
/// and its own words or typed settings. It is never a `Debug` print, and the effective settings
/// enter the key's `settings` part instead. `None` for a `parts` target, which runs nothing itself.
pub(in crate::verdict_cache) fn action(
    loaded: &Loaded,
    (target, run): (&str, &Run),
    (steps, inherits): (&[(&str, &Step)], &Inherits),
    built: Built,
) -> Option<Vec<OsString>> {
    let def = loaded.project.target.get(target);
    let written = def.map(|def| run.kind.written(&def.value, &loaded.root));
    let (kind, words) = match written.as_deref().unwrap_or(&run.kind) {
        RunKind::Command { argv, junit, .. } => {
            let kind = if *junit {
                "test:command-junit"
            } else {
                "test:command"
            };
            (kind, argv.clone())
        }
        RunKind::PerFile(per_file) => ("test:per-file", vec![typed(&PerFileAction::of(per_file))]),
        RunKind::Rust(rust) => ("test:rust", vec![rust_action_json(rust, built)]),
        RunKind::Go(go) => ("test:go", vec![typed(&GoAction::of(go))]),
        RunKind::Suite(suite) => ("test:suite", vec![typed(&SuiteAction::of(suite))]),
        RunKind::Parts(_) => return None,
    };
    let around = AroundAction::of(loaded, target, steps, inherits);
    let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
    let mut action: Vec<OsString> = match around {
        None => vec![kind.into(), cwd.into()],
        Some(around) => vec![
            format!("{kind}+around").into(),
            cwd.into(),
            typed(&around).into(),
        ],
    };
    action.extend(words.into_iter().map(OsString::from));
    Some(action)
}

/// `action`'s typed words as one word.
pub(super) fn typed(action: &impl Serialize) -> String {
    serde_json::to_string(action).expect("an action serializes to JSON")
}

/// What stands around a target's own words, when anything does.
#[derive(Serialize)]
struct AroundAction<'a> {
    wrap: &'a [String],
    steps: Vec<StepAction<'a>>,
    /// The checkout that alone reuses the pass, as a digest, because a key writes the checkout's
    /// own path as one word that is the same in every worktree.
    checkout: Option<String>,
    /// The cases that the skip list leaves out today, by name. One whose day has come is none of
    /// them, so a pass made without the case answers no run that has it.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    left_out: BTreeSet<&'a str>,
    /// The test database each launch gets a fresh copy of. Its state is a fact of the key.
    #[serde(skip_serializing_if = "Option::is_none")]
    database: Option<&'a str>,
    /// [`WATCHED`] for a target with resources.
    #[serde(skip_serializing_if = "Option::is_none")]
    watched: Option<u8>,
    /// The texts that take values from the target's services. The values themselves are other ones
    /// in each run, so only the texts count.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    served: &'a BTreeMap<String, String>,
}

#[derive(Serialize)]
struct StepAction<'a> {
    name: &'a str,
    argv: &'a [String],
    wrap: &'a [String],
    /// The config's own text, where `{root}` stands for the checkout's path in every worktree.
    env: Option<&'a BTreeMap<String, Sourced<String>>>,
    /// What the step inherits for each name the target's own `env` sets and its own does not,
    /// because the target's value hides it from the target's environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    inherits: Option<&'a BTreeMap<String, Option<String>>>,
    inputs: Vec<&'a str>,
    outputs: Vec<&'a str>,
    /// [`WATCHED`] for a step that names its `inputs`. For any other one the key holds all that Git
    /// ignores, as it was after the step.
    #[serde(skip_serializing_if = "Option::is_none")]
    watched: Option<u8>,
}

/// What the watch on a target sees behind a step or a command of a resource. Since 2 it sees a test
/// read what they made in a new folder. A pass from before may lack such a file, so it answers
/// nothing.
const WATCHED: u8 = 2;

impl<'a> AroundAction<'a> {
    fn of(
        loaded: &'a Loaded,
        target: &str,
        steps: &[(&'a str, &'a Step)],
        inherits: &'a Inherits,
    ) -> Option<Self> {
        let run = &loaded.config.runs[target];
        let wrap = &run.wrap;
        let database = run.database.as_deref();
        let own = loaded.bound_to_checkout(target);
        let checkout = || {
            let root = loaded.root.as_os_str().as_encoded_bytes();
            fastgate_base::hex::encode(Sha256::digest(root))
        };
        let left_out: BTreeSet<_> = run.left_out().map(|entry| entry.case.as_str()).collect();
        let watched = (!run.resources.is_empty()).then_some(WATCHED);
        let empty = wrap.is_empty() && steps.is_empty() && !own && left_out.is_empty();
        let more = database.is_some() || watched.is_some();
        (!empty || more).then(|| Self {
            wrap,
            steps: steps
                .iter()
                .map(|(name, step)| StepAction::of(loaded, (name, step), inherits.get(*name)))
                .collect(),
            checkout: own.then(checkout),
            left_out,
            database,
            watched,
            served: &run.resource_env,
        })
    }
}

impl<'a> StepAction<'a> {
    fn of(
        loaded: &'a Loaded,
        (name, step): (&'a str, &'a Step),
        inherits: Option<&'a BTreeMap<String, Option<String>>>,
    ) -> Self {
        let Step {
            argv,
            inputs,
            outputs,
            wrap,
            env: _,
            // A step that ran past its limit failed, so no pass follows it.
            timeout: _,
        } = step;
        Self {
            name,
            argv,
            wrap,
            env: loaded.project.step.get(name).map(|def| &def.value.env),
            inherits,
            inputs: inputs.iter().map(|path| path.glob.as_str()).collect(),
            outputs: outputs.iter().map(|path| path.glob.as_str()).collect(),
            watched: (!inputs.is_empty()).then_some(WATCHED),
        }
    }
}

// Each action takes its settings apart by name, so one added later does not compile until it
// enters the key here or is left out with its reason.

#[derive(Serialize)]
struct PerFileAction<'a> {
    files: &'a [String],
    argv: &'a [String],
    junit: bool,
}

impl<'a> PerFileAction<'a> {
    fn of(per_file: &'a PerFile) -> Self {
        let PerFile {
            files,
            argv,
            junit,
            // In the key's `settings` part.
            parallel: _,
        } = per_file;
        Self {
            files,
            argv,
            junit: *junit,
        }
    }
}

#[derive(Serialize)]
struct GoAction<'a> {
    packages: &'a [String],
    trimpath: Option<bool>,
}

impl<'a> GoAction<'a> {
    fn of(go: &'a GoTest) -> Self {
        let GoTest {
            packages,
            trimpath,
            // In the key's `settings` part.
            parallel: _,
        } = go;
        Self {
            packages,
            trimpath: *trimpath,
        }
    }
}

#[derive(Serialize)]
struct SuiteAction<'a> {
    tool: &'a SuiteTool,
    paths: &'a [String],
    args: &'a [String],
    executable: Option<&'a Path>,
    launcher: &'a [String],
}

impl<'a> SuiteAction<'a> {
    fn of(suite: &'a Suite) -> Self {
        let Suite {
            tool,
            paths,
            args,
            executable,
            launcher,
            // In the key's `settings` part.
            parallel: _,
        } = suite;
        Self {
            tool,
            paths,
            args,
            executable: executable.as_deref(),
            launcher,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_suite_is_keyed_by_its_tool_and_by_each_of_its_words() {
        let plain = |tool| Suite {
            tool,
            paths: Vec::new(),
            args: Vec::new(),
            executable: None,
            launcher: Vec::new(),
            parallel: true,
        };
        let word = || vec!["x".to_owned()];
        let suites = [
            plain(SuiteTool::Vitest {
                runtime: Default::default(),
            }),
            plain(SuiteTool::Jest),
            plain(SuiteTool::Bun {
                isolate: false,
                bunfig: None,
                files: None,
            }),
            plain(SuiteTool::Bun {
                isolate: true,
                bunfig: None,
                files: None,
            }),
            Suite {
                paths: word(),
                ..plain(SuiteTool::Jest)
            },
            Suite {
                args: word(),
                ..plain(SuiteTool::Jest)
            },
            Suite {
                launcher: word(),
                ..plain(SuiteTool::Jest)
            },
            Suite {
                executable: Some("x".into()),
                ..plain(SuiteTool::Jest)
            },
        ];
        let keys: BTreeSet<_> = suites
            .iter()
            .map(|suite| typed(&SuiteAction::of(suite)))
            .collect();
        assert_eq!(keys.len(), suites.len(), "{keys:#?}");
        // Whether its tests may run side by side stands in the key's settings.
        let alone = Suite {
            parallel: false,
            ..plain(SuiteTool::Jest)
        };
        assert!(keys.contains(&typed(&SuiteAction::of(&alone))));
    }
}
