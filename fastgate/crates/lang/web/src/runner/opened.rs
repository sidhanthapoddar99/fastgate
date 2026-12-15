//! The recorder that tells what each Vitest or Jest test file opens, so a later run leaves out the
//! test files that an edit cannot reach. It works through the tool's own internals, so only the
//! versions it was tried with are recorded.

use super::{OLDEST_JEST, OLDEST_VITEST, Start, stopped};
use crate::install;
use fastgate_run::opened::Plan;
use fastgate_workspace::config::{Suite, SuiteTool};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const VITEST: &[&str] = &["4.1.12", "5.0.3", "5.1.2"];
const JEST: &[&str] = &["29.7.0", "30.5.2"];

const RECORDER: [(&str, &str); 3] = [
    (
        "record.cjs",
        include_str!("../../../../../reporters/opened/record.cjs"),
    ),
    (
        "vitest.cjs",
        include_str!("../../../../../reporters/opened/vitest.cjs"),
    ),
    (
        "jest.cjs",
        include_str!("../../../../../reporters/opened/jest.cjs"),
    ),
];

/// Where Jest keeps what it compiled while it was recorded. Counts up with the recorder, because
/// what a compiled file was made from is known only for a file compiled under it.
const JEST_CACHE: &str = "recorded-1";
const TRANSFORMS: &str = "opened.jsonl";

/// Whether the recorder knows the project's tool. Nothing for Bun, which has no hooks to record by.
pub(crate) fn records(root: &Path, cwd: &Path, suite: &Suite) -> Option<Result<(), String>> {
    let (oldest, known) = match suite.tool {
        SuiteTool::Vitest => (OLDEST_VITEST, VITEST),
        SuiteTool::Jest => (OLDEST_JEST, JEST),
        _ => return None,
    };
    if suite.executable.is_some() {
        return Some(Err(
            "the target names its own `executable`, which the recorder does not know".into(),
        ));
    }
    let found = install::tool(root, cwd, suite.tool.name(), oldest);
    Some(found.and_then(|found| allowed(suite.tool.name(), &found.version, known)))
}

fn allowed(tool: &str, version: &str, known: &[&str]) -> Result<(), String> {
    match known.contains(&version) {
        true => Ok(()),
        false => Err(format!(
            "what each test file opens is recorded only with {tool} {}, and the project has {version}",
            known.join(", ")
        )),
    }
}

/// One start of the tool under the recorder.
pub(super) struct Recording {
    script: PathBuf,
    out: PathBuf,
}

impl Recording {
    /// Writes the recorder and its plan for `start`. `jest_cache` is Jest's own cache folder.
    pub(super) fn begin(
        start: &Start<'_>,
        plan: &Plan,
        jest_cache: Option<&Path>,
    ) -> fastgate_diag::Result<Self> {
        let written = || -> io::Result<Self> {
            let (recorder, out) = (start.folder.join("recorder"), start.folder.join("opened"));
            fs::create_dir(&recorder)?;
            fs::create_dir(&out)?;
            for (name, text) in RECORDER {
                fs::write(recorder.join(name), text)?;
            }
            let plan = serde_json::json!({
                "tool": start.suite.tool.name(),
                "root": plan.root,
                "kept": plan.kept.keys().collect::<Vec<_>>(),
                "transforms": jest_cache.map(|folder| folder.join(TRANSFORMS)),
            });
            fs::write(out.join("plan.json"), plan.to_string())?;
            let script = recorder.join("record.cjs");
            Ok(Self { script, out })
        };
        written().map_err(|e| {
            let why = format!("the recorder of what it opens could not be written: {e}");
            stopped(start.ctx, &why)
        })
    }

    /// What Node needs before the tool's script.
    pub(super) fn node(&self) -> [String; 2] {
        let script = self.script.to_string_lossy().into_owned();
        ["--require".into(), script]
    }

    pub(super) fn env(&self) -> [(String, String); 2] {
        let out = self.out.to_string_lossy().into_owned();
        [
            ("FASTGATE_OPENED".into(), out),
            // A module from Vitest's own cache does not show what it was made from.
            ("VITEST_FS_MODULE_CACHE".into(), "false".into()),
        ]
    }

    /// What the recorder left, or why there is nothing.
    pub(super) fn end(&self) -> Result<String, String> {
        fs::read_to_string(self.out.join("opened.json"))
            .map_err(|_| "the recorder of what each test file opens did not end".into())
    }
}

/// The folder in `cache` for what Jest compiles while it is recorded. The list of what the
/// compilers read lies in it. Without that list nothing in the folder can be used.
pub(super) fn jest_cache(cache: &Path) -> io::Result<PathBuf> {
    let folder = cache.join(JEST_CACHE);
    let list = folder.join(TRANSFORMS);
    if folder.exists() && !list.exists() {
        fs::remove_dir_all(&folder)?;
    }
    fs::create_dir_all(&folder)?;
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(list)?;
    Ok(folder)
}

/// Whether a file of this name can decide how Node, the test tools or their compilers read other
/// files.
pub(crate) fn configures(name: &str) -> bool {
    let name = name.to_lowercase();
    let start = |start| name.starts_with(start) && name.ends_with(".json");
    name.starts_with('.')
        || name.contains(".config.")
        || name.starts_with("vitest.workspace.")
        || start("tsconfig")
        || start("jsconfig")
        || matches!(
            name.as_str(),
            "package.json"
                | "package-lock.json"
                | "npm-shrinkwrap.json"
                | "pnpm-lock.yaml"
                | "pnpm-workspace.yaml"
                | "yarn.lock"
                | "bun.lock"
                | "bun.lockb"
                | "deno.json"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_version_the_recorder_was_tried_with_is_recorded() {
        assert_eq!(allowed("vitest", "5.1.2", VITEST), Ok(()));
        for version in ["5.1.3", "5.1", "5.1.2-beta.1", "6.0.0", ""] {
            let why = allowed("vitest", version, VITEST).unwrap_err();
            assert!(why.contains("5.1.2") && why.ends_with(version), "{why}");
        }
    }

    #[test]
    fn a_compiled_file_is_used_only_with_the_list_of_what_it_was_made_from() {
        let cache = tempfile::tempdir().unwrap();
        let folder = jest_cache(cache.path()).unwrap();
        fs::write(folder.join("compiled"), "").unwrap();
        jest_cache(cache.path()).unwrap();
        assert!(folder.join("compiled").exists());
        fs::remove_file(folder.join(TRANSFORMS)).unwrap();
        jest_cache(cache.path()).unwrap();
        assert!(!folder.join("compiled").exists() && folder.join(TRANSFORMS).exists());
    }

    #[test]
    fn a_config_file_of_any_tool_counts_for_every_test_file() {
        for name in [
            ".babelrc",
            "Vite.config.ts",
            "tsconfig.build.json",
            "package.json",
            ".env",
        ] {
            assert!(configures(name), "{name}");
        }
        for name in ["config.ts", "index.js", "tsconfig.ts", "data.json"] {
            assert!(!configures(name), "{name}");
        }
    }
}
