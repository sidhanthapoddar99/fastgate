//! The calls of `dotnet` for one target, with build servers that are this run's alone.

use super::{errors, modules::Modules, report, stopped};
use crate::project::Project;
use crate::{AFTER_SDK, sdk};
use fastgate_run::contract::{Executed, RunCtx};
use fastgate_run::judge::tool_error::ToolError;
use fastgate_run::process::Ended;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// The most errors of a build that are told. The log holds them all.
const MOST_ERRORS: usize = 20;
/// The last lines that stay with a run that has no report.
const LAST_LINES: usize = 100;

/// How long a server may take to end.
const SHUTDOWN: Duration = Duration::from_secs(10);

/// What every call gets: no server that outlives it, no banner, and English words to read.
const ENV: [(&str, &str); 8] = [
    ("MSBUILDDISABLENODEREUSE", "1"),
    ("DOTNET_CLI_USE_MSBUILD_SERVER", "false"),
    ("MSBUILDTERMINALLOGGER", "off"),
    ("DOTNET_NOLOGO", "1"),
    ("DOTNET_CLI_TELEMETRY_OPTOUT", "1"),
    ("DOTNET_GENERATE_ASPNET_CERTIFICATE", "false"),
    ("DOTNET_CLI_WORKLOAD_UPDATE_NOTIFY_DISABLE", "1"),
    ("DOTNET_CLI_UI_LANGUAGE", "en"),
];
/// How many processors a .NET program sees, so it starts no more threads than the run was granted.
const PROCESSORS: &str = "DOTNET_PROCESSOR_COUNT";
/// NuGet's lock over the shared package cache lies in its scratch folder, normally under `TMPDIR`.
/// Each fastgate run gets its own `TMPDIR`, so runs that share the package cache need a shared
/// scratch folder unless the project or user chose one.
const NUGET_SCRATCH: &str = "NUGET_SCRATCH";
const NUGET_PACKAGES: &str = "NUGET_PACKAGES";
/// How many trailing non-empty lines of a failed `dotnet restore` stay on the diagnostic.
const RESTORE_TAIL: usize = 20;

/// What MSBuild reads into each project, so that its module gets a report folder of its own.
const REPORTER: &str = include_str!("../../../../../reporters/dotnet.targets");

/// What one call of `dotnet` left.
pub(super) struct Heard {
    pub ended: Ended,
    /// The first errors of the build.
    pub errors: Vec<ToolError>,
    /// How many report files the modules told of.
    pub files: usize,
    /// How many tests the summary counts.
    pub total: Option<usize>,
    pub last: VecDeque<String>,
}

pub(super) struct Start<'a> {
    ctx: &'a RunCtx<'a>,
    cwd: &'a Path,
    env: Vec<(String, String)>,
    /// The name of the pipe that this run's compiler server listens on.
    pipe: String,
    server: Option<PathBuf>,
}

impl<'a> Start<'a> {
    /// `folder` belongs to this run alone, so its name names the run.
    pub(super) fn new(ctx: &'a RunCtx<'a>, cwd: &'a Path, folder: &Path, width: u32) -> Self {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        let pipe = format!("fastgate-{}-{name}", std::process::id());
        let mut env: Vec<_> = ENV.map(|(name, value)| (name.into(), value.into())).into();
        if !ctx.run.env.contains_key(PROCESSORS) {
            env.push((PROCESSORS.into(), width.to_string()));
        }
        if !has_env(ctx, NUGET_SCRATCH)
            && let Some(scratch) = shared_nuget_scratch(ctx)
        {
            env.push((NUGET_SCRATCH.into(), scratch));
        }
        Self {
            ctx,
            cwd,
            env,
            pipe,
            server: None,
        }
    }

    /// The version of the SDK that the folder gets. It settles the compiler server too: one on a
    /// pipe of this run, or none when its program is not found, because nothing could stop it.
    pub(super) fn version(&mut self) -> fastgate_diag::Result<String> {
        let mut said = Vec::new();
        let mut wrong = Vec::new();
        let ended = self.ctx.launcher.run_observed(
            &words(&["dotnet", "--version"]),
            &self.env,
            self.ctx.target_cap(),
            &mut |line| {
                said.push(line.to_owned());
                true
            },
            &mut |line| wrong.push(line.to_owned()),
        )?;
        let version = said.last().map(|line| line.trim().to_owned());
        let version = version.filter(|line| line.starts_with(|c: char| c.is_ascii_digit()));
        let (Some(0), Some(version)) = (ended.exit, version) else {
            let mut lines = said.iter().chain(&wrong).map(|line| line.trim());
            let first = lines.find(|line| !line.is_empty()).unwrap_or("nothing");
            let why = format!("`dotnet --version` gives no version of an SDK: {first}");
            return Err(stopped(self.ctx, &self.ctx.launcher.redact(&why)));
        };
        self.server = sdk::installed(self.cwd, &|name| self.ctx.launcher.variable(name))
            .map(|(_, root)| root.join("sdk").join(&version))
            .map(|sdk| sdk.join("Roslyn/bincore/VBCSCompiler.dll"))
            .filter(|server| server.is_file());
        self.env.push(match self.server {
            Some(_) => ("SharedCompilationId".into(), self.pipe.clone()),
            None => ("UseSharedCompilation".into(), "false".into()),
        });
        Ok(version)
    }

    /// Gives each module a folder below `folder`. A project that sets [`AFTER_SDK`] itself wins,
    /// and then its report is missing, which is a fault.
    pub(super) fn report_apart(&mut self, folder: &Path) -> std::io::Result<()> {
        let file = folder.join("reports.targets");
        std::fs::write(&file, REPORTER)?;
        // A build compiles again when a file it read is newer than its output.
        let file_time = std::fs::File::options().append(true).open(&file)?;
        file_time.set_modified(UNIX_EPOCH + Duration::from_secs(24 * 60 * 60))?;
        let mut files = file.display().to_string();
        let theirs = self.ctx.launcher.variable(AFTER_SDK);
        if let Some(theirs) = theirs.filter(|files| !files.is_empty()) {
            files = format!("{files};{theirs}");
        }
        self.env.push((AFTER_SDK.into(), files));
        let folder = folder.display().to_string();
        self.env.push(("FastgateReports".into(), folder));
        Ok(())
    }

    /// Restores the packages, unless that was done after the last change. `Some` is a restore that
    /// failed.
    pub(super) fn restore(&self, project: &Project) -> fastgate_diag::Result<Option<Executed>> {
        if Modules::of(project).is_ok_and(|modules| modules.restored()) {
            return Ok(None);
        }
        let file = project.file.display().to_string();
        let heard = self.call(&words(&["dotnet", "restore", &file]))?;
        if heard.ended.exit == Some(0) {
            return Ok(None);
        }
        let unbuilt = report::unbuilt(self.ctx, &heard);
        Ok(Some(
            unbuilt.ok_or_else(|| restore_stopped(self.ctx, &heard.last))?,
        ))
    }

    /// Runs the tests, and ends the compiler server that the build started.
    pub(super) fn test(&self, argv: &[String]) -> fastgate_diag::Result<Heard> {
        let _run = fastgate_base::trace::target_span("dotnet_test", self.ctx.target);
        let heard = self.call(argv)?;
        let launcher = self.ctx.launcher;
        if let Some(server) = self.server.as_ref().filter(|_| !heard.ended.killed) {
            let server = server.display().to_string();
            let pipe = format!("-pipename:{}", self.pipe);
            let argv = words(&["dotnet", &server, &pipe, "-shutdown"]);
            launcher.run(&argv, &self.env, SHUTDOWN, &mut |_| false)?;
        }
        // A server that is still there is found here, and is a fault.
        launcher.freeze()?;
        Ok(heard)
    }

    fn call(&self, argv: &[String]) -> fastgate_diag::Result<Heard> {
        let mut errors: Vec<ToolError> = Vec::new();
        let (mut files, mut total, mut summary) = (0, None, false);
        let mut last = VecDeque::new();
        let cap = self.ctx.target_cap();
        let launcher = self.ctx.launcher;
        let ended = launcher.run(argv, &self.env, cap, &mut |line| {
            files += line.matches("Results File: ").count();
            summary |= line.starts_with("Test run summary:");
            if let Some(count) = line.trim().strip_prefix("total: ").filter(|_| summary) {
                total = count.trim().parse().ok();
            }
            let line = launcher.redact(line);
            // A build tells each error twice: as it meets it, and in its summary.
            if let Some(error) = errors::error(self.ctx.root, &line)
                && errors.len() < MOST_ERRORS
                && !errors.contains(&error)
            {
                errors.push(error);
            }
            if last.len() == LAST_LINES {
                last.pop_front();
            }
            last.push_back(line);
            true
        })?;
        Ok(Heard {
            ended,
            errors,
            files,
            total,
            last,
        })
    }
}

fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

fn has_env(ctx: &RunCtx<'_>, name: &str) -> bool {
    ctx.run.env.get(name).is_some_and(|v| !v.is_empty())
        || ctx.launcher.variable(name).is_some_and(|v| !v.is_empty())
}

/// A user-shared scratch folder beside the NuGet package cache, so concurrent runs lock the same
/// place instead of separate per-run `TMPDIR` folders.
fn shared_nuget_scratch(ctx: &RunCtx<'_>) -> Option<String> {
    let packages = ctx
        .run
        .env
        .get(NUGET_PACKAGES)
        .filter(|v| !v.is_empty())
        .cloned()
        .or_else(|| {
            ctx.launcher
                .variable(NUGET_PACKAGES)
                .filter(|v| !v.is_empty())
        });
    let path = match packages {
        Some(packages) => {
            let dir = PathBuf::from(packages);
            if dir.file_name().is_some_and(|name| name == "packages")
                && let Some(parent) = dir.parent()
            {
                parent.join("scratch")
            } else {
                dir.join(".scratch")
            }
        }
        None => {
            let home = ctx
                .launcher
                .variable("HOME")
                .or_else(|| ctx.launcher.variable("USERPROFILE"))
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(std::env::home_dir)?;
            home.join(".nuget").join("scratch")
        }
    };
    Some(path.display().to_string())
}

/// A `dotnet restore` failure with no structured MSBuild error, carrying its last non-empty lines.
fn restore_stopped(ctx: &RunCtx<'_>, last: &VecDeque<String>) -> Box<fastgate_diag::Diagnostic> {
    let lines: Vec<&str> = last
        .iter()
        .map(|line| line.trim_end())
        .filter(|line| !line.trim().is_empty())
        .collect();
    let tail = &lines[lines.len().saturating_sub(RESTORE_TAIL)..];
    let fault = ctx.cannot_start("`dotnet restore` failed and named no error");
    tail.iter()
        .fold(fault, |fault, line| fault.note(*line))
        .boxed()
}
