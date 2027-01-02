//! Clippy and rustfmt as lint tools: their command lines, exit codes, version records, configs,
//! reports and whole checks, which lint reads through [`fastgate_lint::language::Language`].

use crate::cargo_files::CONFIG_FOLDER;
use crate::language::Rust;
use crate::metadata::{Query, lint::Metadata};
use crate::toolchain::Launch;
use fastgate_base::toolchain_files;
use fastgate_diag::findings::finding::Place;
use fastgate_diag::findings::result::Evidence;
use fastgate_exec::process::capture::Output;
use fastgate_lint::inputs::configs::shown;
use fastgate_lint::language::{Check, Language, Toolchain};
use fastgate_lint::parse::Report;
use fastgate_lint::run::{Ctx, invoke};
use fastgate_lint::tool::{Argv, Exit};
use fastgate_lint::tools::PassReads;
use fastgate_workspace::check::{ClippyOptions, Tool, Unit};
use std::collections::BTreeSet;
use std::path::Path;

/// The words of `tool`, limited to `threads`; each tool only checks.
pub(crate) fn argv(tool: Tool, threads: usize) -> Argv {
    let owned = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect();
    match tool {
        Tool::Clippy => clippy_argv(ClippyOptions::default(), threads),
        _ => Argv {
            head: owned(&[
                "--check",
                "--files-with-diff",
                "--verbose",
                "--color",
                "never",
            ]),
            tail: owned(&["--config", "skip_children=true"]),
            threads: Vec::new(),
            env: Vec::new(),
        },
    }
}

/// Clippy's words for `options` and `threads`.
pub(crate) fn clippy_argv(options: ClippyOptions, threads: usize) -> Argv {
    let mut head = vec!["clippy".to_owned(), "--locked".to_owned()];
    if options.all_targets {
        head.push("--all-targets".to_owned());
    }
    if options.no_deps {
        head.push("--no-deps".to_owned());
    }
    head.push("--message-format=json".to_owned());
    Argv {
        head,
        tail: Vec::new(),
        threads: vec!["-j".to_owned(), threads.max(1).to_string()],
        env: vec![("CARGO_BUILD_WARNINGS".to_owned(), "deny".to_owned())],
    }
}

/// The locked workspace Cargo declares at `manifest`, read with the unit's pinned toolchain.
pub(crate) fn metadata(
    unit: &Unit,
    ctx: &Ctx<'_>,
    launch: &Launch,
    manifest: &Path,
) -> invoke::Result<Metadata> {
    let manifest_name = manifest
        .to_str()
        .ok_or_else(|| invoke::unreadable(unit, "needs a UTF-8 Cargo manifest path"))?;
    let query = Query {
        offline: true,
        resolve: false,
    };
    // Cargo runs from the same pinned toolchain as the check.
    let words = query.args(manifest_name);
    let out = invoke::call_in(unit, ctx, launch, Some(Tool::Clippy), &words, &[])?;
    let shown = shown(ctx.root, manifest);
    if out.code != Some(0) {
        return Err(invoke::unreadable_said(
            unit,
            &format!("could not read the locked Cargo workspace of {shown}"),
            &out.stderr,
        ));
    }
    let workspace: Metadata = serde_json::from_str(&out.stdout).map_err(|_| {
        invoke::unreadable_said(
            unit,
            &format!("returned invalid Cargo metadata for {shown}"),
            &out.stderr,
        )
    })?;
    if !workspace.workspace_root.starts_with(ctx.root) {
        return Err(invoke::unreadable(
            unit,
            &format!("the Cargo workspace of {shown} is outside the project"),
        ));
    }
    Ok(workspace)
}

/// `clippy 0.1.97 (a1b2c3d 2026-01-01)` or `rustfmt 1.9.0-stable (a1b2c3d 2026-01-01)`.
fn version(tool: Tool, line: &str) -> Option<&str> {
    let record = line
        .strip_prefix(tool.name())
        .and_then(|line| line.strip_prefix(' '))?;
    let (version, build) = record.split_once(" (")?;
    let build = build.strip_suffix(')')?;
    let (hash, date) = build.split_once(' ')?;
    (hash.len() >= 7
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
        && date.len() == 10
        && date.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
    .then_some(version)
}

impl Language for Rust<'_> {
    fn owns(&self, tool: Tool) -> bool {
        matches!(tool, Tool::Clippy | Tool::Rustfmt)
    }

    fn argv(&self, tool: Tool, threads: usize) -> Argv {
        argv(tool, threads)
    }

    /// rustfmt exits 1 when a file would change; Cargo exits 101 when Clippy denies a warning.
    fn exit(&self, tool: Tool, code: i32) -> Exit {
        match (tool, code) {
            (Tool::Rustfmt, 1) | (Tool::Clippy, 101) => Exit::Findings,
            _ => Exit::Other,
        }
    }

    fn version<'a>(&self, tool: Tool, line: &'a str) -> Option<&'a str> {
        version(tool, line)
    }

    fn version_words(&self, tool: Tool) -> &'static [&'static str] {
        if tool == Tool::Clippy {
            &["clippy"]
        } else {
            &[]
        }
    }

    fn toolchain(&self, unit: &Unit, root: &Path) -> invoke::Result<Box<dyn Toolchain>> {
        crate::toolchain::launch(unit, root).map(|launch| Box::new(launch) as Box<dyn Toolchain>)
    }

    fn report(
        &self,
        tool: Tool,
        out: &Output,
        place: Place<'_>,
        supplied: &[String],
    ) -> Result<Result<Report, String>, String> {
        if tool == Tool::Clippy {
            return Ok(Err("Cargo evidence requires its workspace inventory".into()));
        }
        Ok(crate::rustfmt::report::read(out, place, supplied))
    }

    fn configs(
        &self,
        unit: &Unit,
        root: &Path,
        files: &[String],
    ) -> Result<BTreeSet<String>, String> {
        crate::inputs::watch(unit, root, files)
    }

    fn whole_inputs_known(&self, tool: Tool) -> bool {
        tool == Tool::Clippy
    }

    fn whole_inputs(
        &self,
        unit: &Unit,
        root: &Path,
        project_files: &[String],
    ) -> Result<(BTreeSet<String>, Vec<String>), String> {
        crate::inputs::clippy_inputs(unit, root, project_files)
    }

    fn pass_reads(&self, tool: Tool) -> Option<PassReads> {
        // The invocation fixes skip_children, so rustfmt never discovers
        // more sources. Clippy may open any file of a package it builds.
        let operand: Option<fn(&str) -> bool> = match tool {
            Tool::Rustfmt => Some(crate::rustfmt::operand),
            Tool::Clippy => None,
            _ => return None,
        };
        Some(PassReads {
            operand,
            // rustfmt can resolve a link before it chooses a config.
            names: if tool == Tool::Rustfmt {
                &crate::inputs::FORMAT_CONFIGS
            } else {
                &[]
            },
            own_files: true,
            builds: tool == Tool::Clippy,
            sources: &["rs"],
            ..PassReads::default()
        })
    }

    fn scopes_configs(&self, tool: Tool) -> bool {
        tool == Tool::Rustfmt
    }

    fn check(&self, unit: &Unit, check: Check<'_>) -> invoke::Result<Option<Evidence>> {
        if unit.tool == Tool::Clippy {
            return crate::clippy::run(unit, check.ctx, check.watch, check.result).map(Some);
        }
        crate::rustfmt::run(
            unit,
            check.ctx,
            check.paths,
            check.watch,
            check.scope,
            check.result,
        )
    }

    fn resolution_names(&self) -> &'static [&'static str] {
        const NAMES: [&str; 10] = [
            "Cargo.toml",
            CONFIG_FOLDER,
            ".cargo/config",
            ".cargo/config.toml",
            toolchain_files::NAMES[0],
            toolchain_files::NAMES[1],
            "clippy.toml",
            ".clippy.toml",
            "rustfmt.toml",
            ".rustfmt.toml",
        ];
        &NAMES
    }

    fn lock_dirs(&self) -> &'static [&'static str] {
        // Cargo creates its own locks in its config folder.
        &[CONFIG_FOLDER]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_tool_has_its_own_words() {
        let clippy = argv(Tool::Clippy, 0);
        assert_eq!(
            clippy.words(&["--package=a".into()], &[]),
            [
                "clippy",
                "--locked",
                "--all-targets",
                "--no-deps",
                "--message-format=json",
                "--package=a",
                "-j",
                "1"
            ]
        );
        assert_eq!(clippy.env, [("CARGO_BUILD_WARNINGS".into(), "deny".into())]);
        let scoped = clippy_argv(
            ClippyOptions {
                all_targets: false,
                no_deps: false,
            },
            3,
        );
        assert_eq!(
            scoped.words(&[], &[]),
            ["clippy", "--locked", "--message-format=json", "-j", "3"]
        );
        let rustfmt = argv(Tool::Rustfmt, 8);
        assert_eq!(
            rustfmt.words(&[], &["a.rs".into()]),
            [
                "--check",
                "--files-with-diff",
                "--verbose",
                "--color",
                "never",
                "--config",
                "skip_children=true",
                "a.rs"
            ]
        );
    }

    #[test]
    fn each_tool_reads_its_own_codes() {
        assert_eq!(Rust::new().exit(Tool::Rustfmt, 1), Exit::Findings);
        assert_eq!(Rust::new().exit(Tool::Clippy, 101), Exit::Findings);
        assert_eq!(Rust::new().exit(Tool::Clippy, 1), Exit::Other);
        assert_eq!(Rust::new().exit(Tool::Rustfmt, 101), Exit::Other);
    }

    #[test]
    fn a_version_record_names_its_build() {
        assert_eq!(
            version(Tool::Clippy, "clippy 0.1.97 (abcdef1 2026-01-01)"),
            Some("0.1.97")
        );
        assert_eq!(
            version(Tool::Rustfmt, "rustfmt 1.9.0-stable (abcdef1 2026-01-01)"),
            Some("1.9.0-stable")
        );
        assert_eq!(version(Tool::Clippy, "clippy 0.1.97"), None);
        assert_eq!(
            version(Tool::Rustfmt, "clippy 0.1.97 (abcdef1 2026-01-01)"),
            None
        );
    }
}
