//! What a target runs, as its key holds it: each runner's own words, and what stands around them.

use super::{Built, rust_action_json};
use fastgate_workspace::config::{GoTest, Loaded, PerFile, Run, RunKind, Suite, SuiteTool};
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
    let around = AroundAction::of(loaded, target);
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
    /// The checkout that alone reuses the pass, as a digest, because a key writes the checkout's
    /// own path as one word that is the same in every worktree.
    checkout: Option<String>,
    /// The cases that the skip list leaves out today, by name. One whose day has come is none of
    /// them, so a pass made without the case answers no run that has it.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    left_out: BTreeSet<&'a str>,
    /// [`WATCHED`] for a target with resources.
    #[serde(skip_serializing_if = "Option::is_none")]
    watched: Option<u8>,
    /// The texts that take values from the target's services. The values themselves are other ones
    /// in each run, so only the texts count.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    served: &'a BTreeMap<String, String>,
}

/// What the watch on a target sees behind a command of a resource. Since 2 it sees a test read what
/// that command made in a new folder. A pass from before may lack such a file, so it answers nothing.
const WATCHED: u8 = 2;

impl<'a> AroundAction<'a> {
    fn of(loaded: &'a Loaded, target: &str) -> Option<Self> {
        let run = &loaded.config.runs[target];
        let wrap = &run.wrap;
        let own = loaded.bound_to_checkout(target);
        let checkout = || {
            let root = loaded.root.as_os_str().as_encoded_bytes();
            fastgate_base::hex::encode(Sha256::digest(root))
        };
        let left_out: BTreeSet<_> = run.left_out().map(|entry| entry.case.as_str()).collect();
        let watched = (!run.resources.is_empty()).then_some(WATCHED);
        let empty = wrap.is_empty() && !own && left_out.is_empty();
        (!empty || watched.is_some()).then(|| Self {
            wrap,
            checkout: own.then(checkout),
            left_out,
            watched,
            served: &run.resource_env,
        })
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
