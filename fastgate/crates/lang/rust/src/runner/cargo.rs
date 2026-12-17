//! Cargo supplies build completion, compiled harnesses, package roots and runtime paths.

pub(super) mod compile_error;
mod loader;

use super::ids::rust_binary_id;
use super::{DocPackage, incomplete, remaining};
use crate::jobs::Funding;
use crate::metadata::Query;
use crate::metadata::runner::{Metadata, Package};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::Retire;
use fastgate_exec::process::capture::MAX_OUTPUT;
use fastgate_exec::process::drain::Watch;
use fastgate_run::contract::{CompiledInputs, Executed, RunCtx, SharedBuild};
use fastgate_run::judge::tool_error::ToolError;
use fastgate_run::placement::Placement;
use fastgate_run::process::Captured;
use fastgate_workspace::config::RustBuild;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Binary {
    pub id: String,
    pub executable: String,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

/// The workspace as Cargo describes it, asked once per run for every target with the same command
/// and settings.
pub(super) fn metadata(
    ctx: &RunCtx<'_>,
    build: &RustBuild,
    deadline: Instant,
) -> fastgate_diag::Result<Metadata> {
    let query = Query {
        offline: false,
        resolve: false,
    };
    let mut args = vec!["cargo".to_owned()];
    args.extend(query.args(&build.manifest));
    args.extend(super::args::build_dir_config_args(ctx));
    let result = super::shared::metadata(ctx, &args, deadline)?;
    log_lines(ctx, &result.stderr);
    if result.end.exit != Some(0) || result.end.killed {
        let mut fault = incomplete(ctx, "Cargo metadata did not complete successfully");
        if !build.settings.profile.is_empty() && !result.end.killed {
            // Cargo reads its config before answering metadata. Keep its cause and filename,
            // if provided, even when profile preparation could not read them itself.
            let stderr = String::from_utf8_lossy(&result.stderr);
            let summary = stderr
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .take_while(|line| !line.contains(" |"))
                .take(4)
                .collect::<Vec<_>>()
                .join(" ");
            if !summary.is_empty() {
                fault = fault.note(ctx.launcher.redact(&summary)).boxed();
            }
        }
        return Err(fault);
    }
    serde_json::from_slice(&result.stdout)
        .map_err(|why| incomplete(ctx, format!("Cargo metadata could not be read: {why}")))
}

impl Metadata {
    pub(super) fn doc_packages(
        &self,
        ctx: &RunCtx<'_>,
        build: &RustBuild,
        doc_only: bool,
        deadline: Instant,
    ) -> fastgate_diag::Result<Vec<DocPackage>> {
        if !doc_only && !build.targets.is_default() {
            return Ok(Vec::new());
        }
        let picked = self
            .picked(ctx, build, deadline)?
            .into_values()
            .filter(|package| {
                package.targets.iter().any(|target| {
                    target.doctest
                        || doc_only
                            && target.kind.iter().any(|kind| {
                                matches!(
                                    kind.as_str(),
                                    "lib"
                                        | "rlib"
                                        | "dylib"
                                        | "proc-macro"
                                        | "cdylib"
                                        | "staticlib"
                                )
                            })
                })
            })
            .map(|package| DocPackage {
                spec: package.id.clone(),
                name: package.name.clone(),
                folder: package
                    .manifest_path
                    .parent()
                    .unwrap_or(Path::new(""))
                    .to_owned(),
            })
            .collect::<Vec<_>>();
        Ok(picked)
    }

    /// The packages Cargo selects for the target's own settings, by ID.
    pub(super) fn picked(
        &self,
        ctx: &RunCtx<'_>,
        build: &RustBuild,
        deadline: Instant,
    ) -> fastgate_diag::Result<BTreeMap<&String, &Package>> {
        let mut picked = BTreeMap::new();
        if build.packages.is_empty() {
            // Cargo selects the manifest's package unless the manifest is the workspace root.
            // A root package can explicitly set workspace.default-members, so use Cargo's
            // own defaults when the requested manifest is the workspace manifest.
            let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
            let manifest = cwd.join(&build.manifest);
            if let Some(package) = self.member_manifest(&manifest) {
                picked.insert(&package.id, package);
            } else {
                for id in &self.workspace_default_members {
                    let package = self.find(id).ok_or_else(|| {
                        incomplete(
                            ctx,
                            "a workspace default member is missing from Cargo metadata",
                        )
                    })?;
                    picked.insert(&package.id, package);
                }
            }
        } else {
            for spec in &build.packages {
                if let Some(package) = self.exactly(spec) {
                    picked.insert(&package.id, package);
                } else {
                    picked = self.tree_packages(ctx, build, deadline)?;
                    break;
                }
            }
        }
        Ok(picked)
    }

    fn tree_packages(
        &self,
        ctx: &RunCtx<'_>,
        build: &RustBuild,
        deadline: Instant,
    ) -> fastgate_diag::Result<BTreeMap<&String, &Package>> {
        let result = capture(ctx, &tree_command(build), &[], deadline, 2 * 1024 * 1024)?;
        log_lines(ctx, &result.stderr);
        if result.end.exit != Some(0) || result.end.killed {
            return Err(incomplete(
                ctx,
                "Cargo could not resolve its package selectors",
            ));
        }
        let text = std::str::from_utf8(&result.stdout)
            .map_err(|_| incomplete(ctx, "Cargo's package selection was not UTF-8"))?;
        let mut packages = BTreeMap::new();
        for line in text.lines().filter(|line| !line.is_empty()) {
            let mut matches = self.packages.iter().filter(|package| {
                tree_matches(
                    line,
                    &package.name,
                    &package.version,
                    &package.manifest_path,
                )
            });
            let package = matches
                .next()
                .filter(|_| matches.next().is_none())
                .ok_or_else(|| {
                    incomplete(
                        ctx,
                        "a selected Cargo package was missing or ambiguous in metadata",
                    )
                })?;
            packages.insert(&package.id, package);
        }
        if packages.is_empty() {
            return Err(incomplete(
                ctx,
                "Cargo did not name any selected workspace package",
            ));
        }
        Ok(packages)
    }

    fn member_manifest(&self, manifest: &Path) -> Option<&Package> {
        let manifest = fastgate_base::path::canonical(manifest).ok()?;
        if fastgate_base::path::canonical(self.workspace_root.join("Cargo.toml"))
            .ok()
            .as_ref()
            == Some(&manifest)
        {
            return None;
        }
        self.packages.iter().find(|p| {
            fastgate_base::path::canonical(&p.manifest_path)
                .ok()
                .as_ref()
                == Some(&manifest)
        })
    }

    /// The one package `spec` names by its ID, its name or `name@version`, if exactly one.
    pub(super) fn exactly(&self, spec: &str) -> Option<&Package> {
        let mut candidates = self.packages.iter().filter(|package| {
            spec == package.id
                || spec == package.name
                || spec == format!("{}@{}", package.name, package.version)
        });
        candidates.next().filter(|_| candidates.next().is_none())
    }

    pub(super) fn find(&self, id: &str) -> Option<&Package> {
        self.packages.iter().find(|package| package.id == id)
    }
}

impl Package {
    fn cwd(&self, ctx: &RunCtx<'_>) -> fastgate_diag::Result<&Path> {
        self.manifest_path
            .parent()
            .filter(|path| path.is_absolute())
            .ok_or_else(|| incomplete(ctx, "Cargo did not give an absolute package directory"))
    }
}

pub(super) enum Build {
    Ready(Vec<Binary>),
    Failed(Diagnostic),
}

/// The features a target's tests were built with, as its report names them: its group's, from
/// the group's one build, or its own packages' alone.
pub(super) const GROUP: &str = "group";
pub(super) const ALONE: &str = "alone";
/// The whole build of a target that this run narrows to a part of it.
pub(super) const WHOLE: &str = "whole";

/// Result of a guarded Cargo build call, carrying the captured output, any stale-build guard
/// report, and the observed first-party compiled/build-script inputs.
pub(super) struct GuardedBuild {
    pub captured: Captured,
    pub compiler: Option<String>,
    pub stale_guard: Option<fastgate_diag::StaleBuildGuard>,
    pub observed_inputs: Option<crate::stale_guard::ObservedInputs>,
}

/// The target's built binaries, or why they did not build, and what the result says of the build.
pub(super) struct BuiltTarget {
    pub build: Build,
    pub proof: Proof,
}

/// What a target's result says of its build: the features its tests were built with, whether it
/// used another target's build, any stale-build guard report, and the observed compiled inputs.
pub(super) struct Proof {
    pub features: &'static str,
    pub shared_build: Option<SharedBuild>,
    pub stale_guard: Option<fastgate_diag::StaleBuildGuard>,
    pub compiled_inputs: Option<CompiledInputs>,
}

impl Proof {
    pub(super) fn add_to(self, executed: &mut Executed) {
        executed.build_mode = Some(self.features);
        executed.shared_build = self.shared_build;
        executed.stale_guard = self.stale_guard;
        executed.compiled_inputs = self.compiled_inputs;
    }
}

/// The target's test binaries and the features they were built with: from its group's one build
/// when it has a group and that build reached the target's tests, else from a build of its own.
/// `funding` says how widely the run funds the target's builds beyond its own share.
pub(super) fn build(
    ctx: &RunCtx<'_>,
    settings: &RustBuild,
    planned: &super::Planned<'_>,
    (member, stream): (&super::pool::slots::Member, Option<&Stream<'_>>),
    funding: Option<&Funding>,
) -> fastgate_diag::Result<BuiltTarget> {
    if let (Some(group), Some(own)) = (&settings.group, &planned.own) {
        let target = (settings, &**group, own);
        let built = super::group::build(ctx, target, planned, (member, stream), funding)?;
        if let Some(built) = built {
            return Ok(built);
        }
        ctx.launcher
            .note("fastgate: building the target alone, with its own packages' features");
    }
    let funding = funding.and_then(Funding::outside_group);
    alone(ctx, settings, planned, (member, stream, funding))
}

/// A build of the target's own packages, as wide as the run funds it when its output folder does.
fn alone(
    ctx: &RunCtx<'_>,
    settings: &RustBuild,
    planned: &super::Planned<'_>,
    (member, stream, funding): (
        &super::pool::slots::Member,
        Option<&Stream<'_>>,
        Option<&Funding>,
    ),
) -> fastgate_diag::Result<BuiltTarget> {
    let (metadata, deadline) = (planned.metadata, planned.deadline);
    let mut args = words(&["cargo", "test", "--no-run", "--message-format=json"]);
    args.extend(super::args::cargo_args(settings));
    args.extend(super::args::cargo_target_args(&settings.targets));
    let placed = super::args::test_command(ctx, args.clone(), planned.profile_config);
    let extra_env = super::shared::incremental_env_pair(planned.incremental_env);
    let (target_dir, build_dir) = crate::stale_guard::output_dirs(ctx, settings, metadata);
    let guarded = guarded_build(
        ctx,
        &placed,
        &extra_env,
        (funding, None),
        (Some(member), stream),
        (metadata, (&target_dir, &build_dir)),
        planned.compiler,
        false,
        deadline,
    )?;
    let (parsed, finished) = judged(ctx, &guarded.captured)?;
    // Only a target that leaves its packages to Cargo is ever narrowed to a part of its build.
    if finished && settings.packages.is_empty() {
        let held = super::held::Held::of(ctx, &args, planned, &build_dir);
        held.inspect(super::held::Held::keep);
    }
    let build = if finished {
        parsed.ready(ctx, metadata, stream.map(|stream| stream.quiet), deadline)?
    } else {
        let error = parsed.first_error(|_| true).or_else(|| {
            compile_error::printed(&guarded.captured.stderr, &|text| ctx.launcher.redact(text))
        });
        Build::Failed(ToolError::explain(
            error,
            Diagnostic::error(
                &code::TARGET_FAILED,
                format!("target `{}`: Cargo failed to build the tests", ctx.target),
            ),
        ))
    };
    let observed = guarded.observed_inputs;
    Ok(BuiltTarget {
        build,
        proof: Proof {
            features: ALONE,
            shared_build: None,
            stale_guard: guarded.stale_guard,
            compiled_inputs: observed.map(|read| read.into_compiled_inputs(&BTreeSet::new())),
        },
    })
}

/// What Cargo reported of a build, and whether the build finished. A build that was stopped, or
/// whose exit and report do not agree, is an error.
pub(super) fn judged(
    ctx: &RunCtx<'_>,
    built: &Captured,
) -> fastgate_diag::Result<(BuildMessages, bool)> {
    log_lines(ctx, &built.stderr);
    if built.end.killed {
        return Err(incomplete(ctx, "Cargo exceeded the Rust target deadline"));
    }
    let parsed = parse_build(ctx, &built.stdout)?;
    match (built.end.exit, parsed.finished) {
        (Some(0), Some(true)) => Ok((parsed, true)),
        (Some(101), Some(false)) => {
            super::had_room(ctx, built)?;
            Ok((parsed, false))
        }
        (Some(code), None) if code != 0 => Err(refused(ctx, &built.stderr)),
        _ => Err(incomplete(
            ctx,
            "Cargo's build report and exit status did not agree",
        )),
    }
}

/// Cargo ended before it started a build, such as over a manifest it cannot read. Its own words say
/// why. The next command makes or mends the lockfile, because `--locked` never
/// writes it.
fn refused(ctx: &RunCtx<'_>, stderr: &[u8]) -> Box<Diagnostic> {
    let why = compile_error::printed(stderr, &|text| ctx.launcher.redact(text));
    let mut fault = *incomplete(ctx, "Cargo stopped before it built anything");
    let says = |words: &str| why.as_ref().is_some_and(|why| why.text.contains(words));
    if says("cannot create the lock file") {
        fault = fault.next("cargo generate-lockfile");
    } else if says("cannot update the lock file") {
        // It adds what the manifests ask for and leaves every other version as it is.
        fault = fault.next("cargo update --workspace");
    }
    ToolError::explain(why, fault).boxed()
}

/// Runs a Cargo build command under the stale-build guard. Each JSON line is checked as it arrives
/// before forwarding to `stream`; once any fresh first-party unit is untrusted, forwarding stops
/// so no case starts from that unit or any unit after it, and Cargo runs once more after emptying
/// each untrusted unit's fingerprint hash file.
#[allow(clippy::too_many_arguments)]
pub(super) fn guarded_build(
    ctx: &RunCtx<'_>,
    argv: &[String],
    extra_env: &[(String, String)],
    funding: (Option<&Funding>, Option<&str>),
    (member, stream): (Option<&super::pool::slots::Member>, Option<&Stream<'_>>),
    (metadata, folders): (&Metadata, (&Path, &Path)),
    compiler_cell: &std::sync::OnceLock<crate::toolchain::CompilerStamp>,
    followed_live: bool,
    deadline: Instant,
) -> fastgate_diag::Result<GuardedBuild> {
    use crate::stale_guard::{MAX_CALLS, NextAction, Session};
    use std::sync::{Arc, Mutex, PoisonError};

    // Acquire Call 1's funding lock BEFORE probing `rustc -vV` or taking Step 1's snapshot so a
    // group member that already marked itself in the folder ledger never stalls before acquiring
    // the build lock and Step 1 always observes the prior funded build's settled records.
    let first_funded = match member {
        Some(member) => super::shared::funding::fund(ctx, funding, member, deadline)?,
        None => super::shared::funding::Funded::own(),
    };
    let collect_observed = !matches!(
        ctx.builder_compiler,
        fastgate_run::contract::BuilderCompiler::Skip
    );
    let begin = || Session::begin(metadata, folders, ctx.invocation, collect_observed);
    let (compiler, mut session) = match compiler_cell.get() {
        Some(known) => (known.clone(), begin()),
        None => std::thread::scope(|s| {
            let asked = s.spawn(|| super::shared::resolve_compiler(ctx, followed_live));
            let session = begin();
            let compiler = asked
                .join()
                .unwrap_or_else(|_| super::shared::resolve_compiler(ctx, followed_live));
            if compiler.version.is_some() {
                let _ = compiler_cell.set(compiler.clone());
            }
            (compiler, session)
        }),
    };
    let compiler_version = compiler.version.clone();
    session.compiler = compiler;
    let session = Arc::new(Mutex::new(session));
    let guard = || session.lock().unwrap_or_else(PoisonError::into_inner);

    let partial = Arc::new(Mutex::new(Vec::<u8>::new()));
    let filtered = stream.map(|stream| {
        let (guard, partial) = (Arc::clone(&session), Arc::clone(&partial));
        let downstream = Arc::clone(&stream.watch);
        let watch: Watch = Arc::new(move |piece: &[u8]| {
            let mut buf = partial.lock().unwrap_or_else(PoisonError::into_inner);
            for part in piece.split_inclusive(|b| *b == b'\n') {
                buf.extend_from_slice(part);
                if part.ends_with(b"\n") {
                    let line = std::mem::take(&mut *buf);
                    let mut guard = guard.lock().unwrap_or_else(PoisonError::into_inner);
                    let forward = guard.observe_line(&line);
                    drop(guard);
                    if forward {
                        downstream(&line);
                    }
                }
            }
        });
        let quiet = stream.quiet;
        Stream { watch, quiet }
    });
    let on_exit = |captured: &Captured| {
        // A followed call was read line by line, up to a last line with no end.
        let rest = match &filtered {
            Some(_) => {
                &std::mem::take(&mut *partial.lock().unwrap_or_else(PoisonError::into_inner))
            }
            None => &captured.stdout,
        };
        let mut guard = guard();
        guard.observe_output(rest);
        guard.record_after_cargo_exit();
    };
    let mut captured = run_with_funded(
        ctx,
        argv,
        extra_env,
        first_funded,
        filtered.as_ref(),
        Some(&on_exit),
        deadline,
    )?;

    // During retries, keep the quiet gate if early cases from earlier trusted units may be
    // running, but forward no output lines so no untrusted unit can start early cases.
    let retry_stream = stream.map(|stream| Stream {
        watch: Arc::new(|_: &[u8]| {}),
        quiet: stream.quiet,
    });
    let on_retry_exit = |captured: &Captured| {
        let mut guard = guard();
        guard.observe_output(&captured.stdout);
        guard.record_after_cargo_exit();
    };
    let mut retry_lock = None;
    for call_num in 1..=MAX_CALLS {
        if captured.end.killed {
            return Ok(GuardedBuild {
                captured,
                compiler: compiler_version,
                stale_guard: guard().report(ctx.root),
                observed_inputs: None,
            });
        }
        let next = guard().end_call(call_num);
        let reset_units = match next.map_err(|why| incomplete(ctx, why))? {
            NextAction::Done => break,
            NextAction::Retry { reset_units } => reset_units,
        };
        // Hold one exclusive retry lock per build folder strictly around emptying/resetting and
        // retry Cargo calls so concurrent builds never empty each other's units in turns. Call 1
        // never takes this lock and releases Cargo's lock before reaching here, so lock order is
        // strictly `retry.lock -> folder.lock -> .cargo-lock` (no cycle possible).
        if retry_lock.is_none() {
            let path = guard().retry_lock_path();
            retry_lock = super::shared::hold(ctx, &path, member, None, deadline)?;
        }
        // Bound first, because a lock taken in the statement itself would be held to its end.
        let prepared = guard().prepare_retry(reset_units, deadline);
        if let Some(note) = prepared.map_err(|why| incomplete(ctx, why))? {
            ctx.launcher.note(&note);
        }
        captured = run_funded_build(
            ctx,
            argv,
            extra_env,
            funding,
            (member, retry_stream.as_ref()),
            Some(&on_retry_exit),
            deadline,
        )?;
    }

    let mut guard = guard();
    guard.record();
    drop(retry_lock);
    Ok(GuardedBuild {
        captured,
        compiler: compiler_version,
        stale_guard: guard.report(ctx.root),
        observed_inputs: collect_observed.then(|| guard.observed_inputs()),
    })
}

#[allow(clippy::too_many_arguments)]
fn run_funded_build(
    ctx: &RunCtx<'_>,
    argv: &[String],
    extra_env: &[(String, String)],
    funding: (Option<&Funding>, Option<&str>),
    (member, stream): (Option<&super::pool::slots::Member>, Option<&Stream<'_>>),
    on_cargo_exit: Option<&dyn Fn(&Captured)>,
    deadline: Instant,
) -> fastgate_diag::Result<Captured> {
    let funded = match member {
        Some(member) => super::shared::funding::fund(ctx, funding, member, deadline)?,
        None => super::shared::funding::Funded::own(),
    };
    run_with_funded(
        ctx,
        argv,
        extra_env,
        funded,
        stream,
        on_cargo_exit,
        deadline,
    )
}

fn run_with_funded(
    ctx: &RunCtx<'_>,
    argv: &[String],
    extra_env: &[(String, String)],
    funded: super::shared::funding::Funded,
    stream: Option<&Stream<'_>>,
    on_cargo_exit: Option<&dyn Fn(&Captured)>,
    deadline: Instant,
) -> fastgate_diag::Result<Captured> {
    let _compile = fastgate_base::trace::target_span("build_compile_link", ctx.target);
    ctx.launcher.building(|| {
        capture_streamed_with_hook(
            ctx,
            argv,
            extra_env,
            funded,
            deadline,
            MAX_OUTPUT,
            stream,
            on_cargo_exit,
        )
    })
}

impl BuildMessages {
    /// The error of the first broken package that `counts`, in the order of their IDs, because the
    /// order Cargo builds them in differs from run to run.
    pub(super) fn first_error(&self, counts: impl Fn(&str) -> bool) -> Option<ToolError> {
        let mut broken = self.broken.iter();
        broken
            .find(|(package, _)| counts(package))
            .map(|(_, error)| error.clone())
    }

    /// Whether the binaries load Rust's dynamic runtime, which only a rustc call can place. The
    /// test binary of a proc macro's own crate always does; a crate that only uses one does not.
    pub(super) fn needs_runtime(&self, ctx: &RunCtx<'_>) -> bool {
        let of_macro = |artifact: &Artifact| {
            let kinds = &artifact.target.crate_types;
            artifact.is_test() && kinds.iter().any(|kind| kind == "proc-macro")
        };
        self.libraries.need_runtime() || self.artifacts.iter().any(of_macro) || prefers_dynamic(ctx)
    }

    /// The test binaries of every kept artifact, for binaries that need no dynamic runtime.
    pub(super) fn binaries_now(
        self,
        ctx: &RunCtx<'_>,
        metadata: &Metadata,
    ) -> fastgate_diag::Result<Vec<Binary>> {
        self.binaries(ctx, metadata, None)
    }

    /// The test binaries of every kept artifact, with the runtime libraries they may load. The
    /// rustc call that finds those libraries proves the target's whole process tree retired, so
    /// it runs behind the closed `quiet` gate of cases that start before the build ends.
    pub(super) fn ready(
        self,
        ctx: &RunCtx<'_>,
        metadata: &Metadata,
        quiet: Option<&super::pool::quiet::Quiet>,
        deadline: Instant,
    ) -> fastgate_diag::Result<Build> {
        let runtime = if self.needs_runtime(ctx) {
            let _closed = quiet.map(|quiet| quiet.close(deadline));
            Some(runtime_libdir(ctx, deadline)?)
        } else {
            None
        };
        self.binaries(ctx, metadata, runtime).map(Build::Ready)
    }
}

fn prefers_dynamic(ctx: &RunCtx<'_>) -> bool {
    [
        "CARGO_ENCODED_RUSTFLAGS",
        "RUSTFLAGS",
        "CARGO_BUILD_RUSTFLAGS",
    ]
    .into_iter()
    .any(|name| {
        let value = ctx.launcher.variable(name);
        value.is_some_and(|value| value.contains("prefer-dynamic"))
    })
}

fn runtime_libdir(ctx: &RunCtx<'_>, deadline: Instant) -> fastgate_diag::Result<PathBuf> {
    let rustc = ctx
        .launcher
        .variable("RUSTC")
        .unwrap_or_else(|| "rustc".into());
    let output = capture(
        ctx,
        &[rustc, "--print".into(), "target-libdir".into()],
        &[],
        deadline,
        256 * 1024,
    )?;
    log_lines(ctx, &output.stderr);
    let path = std::str::from_utf8(&output.stdout).ok().map(str::trim_end);
    path.map(Path::new)
        .filter(|path| {
            output.end.exit == Some(0) && !output.end.killed && path.is_absolute() && path.is_dir()
        })
        .map(Path::to_owned)
        .ok_or_else(|| incomplete(ctx, "could not locate Rust's dynamic runtime libraries"))
}

#[derive(Default, Clone)]
pub(super) struct BuildMessages {
    pub finished: Option<bool>,
    pub artifacts: Vec<Artifact>,
    libraries: loader::Libraries,
    /// The packages whose code Cargo reported an error in, each with its first one.
    pub broken: BTreeMap<String, ToolError>,
}

/// The compiled target an artifact message names.
#[derive(Deserialize, Clone)]
pub(super) struct Target {
    pub name: String,
    pub kind: Vec<String>,
    #[serde(default)]
    crate_types: Vec<String>,
}

#[derive(Deserialize, Clone)]
pub(super) struct Artifact {
    pub package_id: String,
    manifest_path: PathBuf,
    pub target: Target,
    profile: Profile,
    executable: Option<PathBuf>,
    #[serde(default)]
    filenames: Vec<PathBuf>,
    /// The features Cargo built the package with for this artifact.
    #[serde(default)]
    features: Vec<String>,
}

impl Artifact {
    /// Whether Cargo built the artifact with `feature` on.
    pub(super) fn has_feature(&self, feature: &str) -> bool {
        self.features.iter().any(|on| on == feature)
    }

    /// Whether the artifact is a test harness rather than a plain program or library.
    pub(super) fn is_test(&self) -> bool {
        self.profile.test || self.target.kind.first().is_some_and(|kind| kind == "test")
    }

    pub(super) fn executable(&self) -> Option<&Path> {
        self.executable.as_deref()
    }
}

#[derive(Deserialize, Clone)]
struct Profile {
    test: bool,
}

fn parse_build(ctx: &RunCtx<'_>, bytes: &[u8]) -> fastgate_diag::Result<BuildMessages> {
    let mut build = BuildMessages::default();
    for line in bytes
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        build.feed(ctx, line, true)?;
    }
    Ok(build)
}

impl BuildMessages {
    /// Reads one line of Cargo's JSON messages. `notes` writes compiler messages to the target's
    /// log, which only the final reading does, so a message is never logged twice.
    pub(super) fn feed(
        &mut self,
        ctx: &RunCtx<'_>,
        line: &[u8],
        notes: bool,
    ) -> fastgate_diag::Result<()> {
        let build = self;
        let message: Value = serde_json::from_slice(line)
            .map_err(|why| incomplete(ctx, format!("Cargo's build output was not JSON: {why}")))?;
        if build.finished.is_some() {
            return Err(incomplete(
                ctx,
                "Cargo sent extra output after its build result",
            ));
        }
        match message["reason"].as_str() {
            Some("compiler-artifact") => {
                let artifact: Artifact = serde_json::from_value(message)
                    .map_err(|why| incomplete(ctx, format!("invalid Cargo artifact: {why}")))?;
                if artifact
                    .target
                    .crate_types
                    .iter()
                    .any(|kind| kind == "dylib")
                {
                    build.libraries.add_crate(&artifact.filenames);
                }
                if artifact.executable.is_some() {
                    build.artifacts.push(artifact);
                }
            }
            Some("compiler-message") => {
                if let Some(rendered) = message["message"]["rendered"].as_str()
                    && notes
                {
                    ctx.launcher.note(rendered);
                }
                if let Some(error) =
                    compile_error::read(&message, &|text| ctx.launcher.redact(text))
                {
                    let package = message["package_id"].as_str().ok_or_else(|| {
                        incomplete(ctx, "a Cargo compiler error named no package")
                    })?;
                    build.broken.entry(package.to_owned()).or_insert(error);
                }
            }
            Some("build-script-executed") => {
                if let Some(paths) = message["linked_paths"].as_array() {
                    build
                        .libraries
                        .add_linked(paths.iter().filter_map(Value::as_str));
                }
            }
            Some("build-finished") => {
                build.finished = Some(message["success"].as_bool().ok_or_else(|| {
                    incomplete(ctx, "Cargo's build result was missing its success field")
                })?);
            }
            Some(_) => {}
            None => {
                return Err(incomplete(
                    ctx,
                    "Cargo emitted a build record with no reason",
                ));
            }
        }
        Ok(())
    }
}

impl BuildMessages {
    fn binaries(
        self,
        ctx: &RunCtx<'_>,
        metadata: &Metadata,
        runtime_libdir: Option<PathBuf>,
    ) -> fastgate_diag::Result<Vec<Binary>> {
        let mut tools = BTreeMap::new();
        let mut tests = BTreeMap::new();
        let mut profiles = BTreeSet::new();
        for artifact in self.artifacts {
            let test = artifact.is_test();
            let executable = artifact
                .executable
                .expect("only executable artifacts are retained");
            if !executable.is_absolute() {
                return Err(incomplete(ctx, "Cargo gave a relative executable path"));
            }
            let kind = artifact
                .target
                .kind
                .first()
                .map(String::as_str)
                .unwrap_or_default();
            if !test && kind != "bin" {
                continue;
            }
            let Some(package) = metadata.find(&artifact.package_id) else {
                if test {
                    return Err(incomplete(
                        ctx,
                        "a Cargo test artifact has no workspace package",
                    ));
                }
                continue;
            };
            if artifact.manifest_path != package.manifest_path
                || !package.targets.iter().any(|target| {
                    target.name == artifact.target.name && target.kind == artifact.target.kind
                })
            {
                return Err(incomplete(
                    ctx,
                    "a Cargo executable did not match its package target",
                ));
            }
            let Some(dir) = executable.parent() else {
                return Err(incomplete(ctx, "a Cargo executable has no build directory"));
            };
            profiles.insert(loader::profile(dir).to_owned());
            if !test {
                let key = (&package.id, artifact.target.name);
                if let Some(prior) = tools.insert(key, executable.clone())
                    && prior != executable
                {
                    return Err(incomplete(
                        ctx,
                        "Cargo gave two paths for the same sibling binary",
                    ));
                }
                continue;
            }
            let id = rust_binary_id(&package.name, &artifact.target.name, kind);
            if id.is_empty() {
                return Err(incomplete(
                    ctx,
                    format!("unknown Cargo test target kind {kind:?}"),
                ));
            }
            if tests
                .insert(id.clone(), (executable, package, kind.to_owned()))
                .is_some()
            {
                return Err(incomplete(
                    ctx,
                    format!("Cargo gave two test executables for {id:?}"),
                ));
            }
        }
        let loader = self.libraries.env(ctx, &profiles, runtime_libdir)?;
        let snapshot_root = snapshot_root(ctx, metadata)?;
        tests
            .into_iter()
            .map(|(id, (executable, package, kind))| {
                let cwd = package.cwd(ctx)?.to_owned();
                let mut env = loader.clone();
                env.extend([
                    ("CARGO_MANIFEST_DIR".into(), path_text(ctx, &cwd)?),
                    ("CARGO_PKG_NAME".into(), package.name.clone()),
                    ("CARGO_PKG_VERSION".into(), package.version.clone()),
                ]);
                env.extend(snapshot_root.clone());
                // Cargo builds a package's programs for these kinds only, and names them to no other.
                let uses_tools = matches!(kind.as_str(), "test" | "bench");
                for ((owner, name), path) in &tools {
                    if uses_tools && *owner == &package.id {
                        env.push((format!("CARGO_BIN_EXE_{name}"), path_text(ctx, path)?));
                    }
                }
                Ok(Binary {
                    id,
                    executable: path_text(ctx, &executable)?,
                    cwd,
                    env,
                })
            })
            .collect()
    }
}

/// The variable that tells insta, the snapshot library, where the workspace is. Without it each
/// test process that checks a snapshot runs `cargo metadata` to find out, which takes longer than
/// most tests. `None` when no member uses insta, or when the project sets the variable itself.
fn snapshot_root(
    ctx: &RunCtx<'_>,
    metadata: &Metadata,
) -> fastgate_diag::Result<Option<(String, String)>> {
    const NAME: &str = "INSTA_WORKSPACE_ROOT";
    let uses_insta = metadata
        .packages
        .iter()
        .filter(|package| metadata.workspace_members.contains(&package.id))
        .flat_map(|package| &package.dependencies)
        .any(|dependency| dependency.name == "insta");
    let root = &metadata.workspace_root;
    if !uses_insta
        || std::env::var_os(NAME).is_some()
        || ctx.launcher.configured_environment(NAME).is_some()
        || names_in_cargo_config(root, NAME)
    {
        return Ok(None);
    }
    Ok(Some((NAME.into(), path_text(ctx, root)?)))
}

/// Whether a Cargo config that applies at `root` names the variable, or cannot be read.
fn names_in_cargo_config(root: &Path, name: &str) -> bool {
    crate::inputs::cargo_configs_from(root, |name| std::env::var_os(name)).map_or(true, |configs| {
        configs
            .iter()
            .any(|path| match std::fs::read_to_string(path) {
                Ok(text) => text.contains(name),
                Err(why) => why.kind() != std::io::ErrorKind::NotFound,
            })
    })
}

pub(super) fn path_text(ctx: &RunCtx<'_>, path: &Path) -> fastgate_diag::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| incomplete(ctx, "Cargo provided a non-UTF-8 test path"))
}

/// `env` and the variables that keep rustup and mise from installing the toolchain a Cargo command
/// starts on, so a pinned toolchain that is not installed fails with the proxy's own cause and is
/// never downloaded.
pub(super) fn asking_only(env: &[(String, String)]) -> Vec<(String, String)> {
    let kept =
        fastgate_base::env::ASK_ONLY.map(|(name, value)| (name.to_owned(), value.to_owned()));
    env.iter().cloned().chain(kept).collect()
}

/// Runs a Cargo command with `env` added to the target's variables and waits for its whole tree.
pub(super) fn capture(
    ctx: &RunCtx<'_>,
    args: &[String],
    env: &[(String, String)],
    deadline: Instant,
    bytes: usize,
) -> fastgate_diag::Result<Captured> {
    let env = asking_only(env);
    let result = super::lock_wait::watched(ctx, |watch| {
        ctx.launcher
            .run_bounded(args, &env, remaining(ctx, deadline)?, bytes, None, watch)
    })?;
    if ctx.launcher.freeze()? != Retire::Clean {
        return Err(incomplete(ctx, "a Cargo command left a process running"));
    }
    Ok(result)
}

/// Cargo's stdout as it arrives, for a target that starts cases while Cargo still builds, with
/// the gate that keeps those cases apart from Cargo's retirement.
pub(super) struct Stream<'q> {
    pub watch: Watch,
    pub quiet: &'q super::pool::quiet::Quiet,
}

/// [`capture`] as `funded` funds it, with each piece of Cargo's stdout also shown to `stream` as
/// it arrives. Once Cargo exits, no case or listing starts and the cases that run are waited for,
/// until the deadline, because the proof that Cargo's processes retired covers the target's whole
/// process tree.
pub(super) fn capture_streamed(
    ctx: &RunCtx<'_>,
    args: &[String],
    extra_env: &[(String, String)],
    funded: super::shared::funding::Funded,
    deadline: Instant,
    bytes: usize,
    stream: Option<&Stream<'_>>,
) -> fastgate_diag::Result<Captured> {
    capture_streamed_with_hook(ctx, args, extra_env, funded, deadline, bytes, stream, None)
}

#[allow(clippy::too_many_arguments)]
fn capture_streamed_with_hook(
    ctx: &RunCtx<'_>,
    args: &[String],
    extra_env: &[(String, String)],
    funded: super::shared::funding::Funded,
    deadline: Instant,
    bytes: usize,
    stream: Option<&Stream<'_>>,
    on_cargo_exit: Option<&dyn Fn(&Captured)>,
) -> fastgate_diag::Result<Captured> {
    let mut env = funded.env();
    env.extend_from_slice(extra_env);
    let began = Instant::now();
    let ended = |captured: &fastgate_diag::Result<Captured>| {
        if let (Some(Placement::Lane(lane)), Some(_)) = (ctx.placement, on_cargo_exit) {
            let passed = |done: &Captured| done.end.exit == Some(0) && !done.end.killed;
            let passed = captured.as_ref().is_ok_and(passed);
            crate::builds::lane::built(lane, began.elapsed(), passed);
        }
    };
    let Some(stream) = stream else {
        // `capture` ends in an error whenever Cargo's tree is not shown retired.
        let captured = capture(ctx, args, &env, deadline, bytes);
        ended(&captured);
        match &captured {
            Ok(result) if !result.end.killed => {
                if let Some(hook) = on_cargo_exit {
                    hook(result);
                }
            }
            Err(_) => funded.keep(),
            _ => {}
        }
        return captured;
    };
    let env = asking_only(&env);
    let result = super::lock_wait::watched(ctx, |watch| {
        ctx.launcher.run_bounded(
            args,
            &env,
            remaining(ctx, deadline)?,
            bytes,
            Some(std::sync::Arc::clone(&stream.watch)),
            watch,
        )
    });
    ended(&result);
    let result = match result {
        Ok(result) => result,
        Err(why) => {
            funded.keep();
            return Err(why);
        }
    };
    if !result.end.killed
        && let Some(hook) = on_cargo_exit
    {
        hook(&result);
    }
    let funded = funded.after(&result.end);
    let (closed, _) = stream.quiet.close(deadline);
    let retired = ctx.launcher.freeze();
    drop(closed);
    if let Some(funded) = funded
        && !matches!(retired, Ok(Retire::Clean))
    {
        funded.keep();
    }
    if retired? != Retire::Clean {
        return Err(incomplete(ctx, "a Cargo command left a process running"));
    }
    Ok(result)
}

pub(super) fn log_lines(ctx: &RunCtx<'_>, bytes: &[u8]) {
    for line in String::from_utf8_lossy(bytes).lines() {
        ctx.launcher.note(line);
    }
}

pub(super) fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

fn tree_command(build: &RustBuild) -> Vec<String> {
    let mut argv = words(&[
        "cargo",
        "tree",
        "--depth",
        "0",
        "--prefix",
        "none",
        "--no-dedupe",
        "--color",
        "never",
    ]);
    argv.extend(super::args::cargo_selection_args(build));
    argv
}

fn tree_matches(line: &str, name: &str, version: &str, manifest: &Path) -> bool {
    manifest
        .parent()
        .is_some_and(|dir| line == format!("{name} v{version} ({})", dir.display()))
}
