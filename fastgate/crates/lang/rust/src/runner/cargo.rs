//! Cargo supplies build completion, compiled harnesses, package roots and runtime paths.

pub(super) mod compile_error;

use super::ids::rust_binary_id;
use super::{DocPackage, incomplete, remaining};
use crate::jobs::Funding;
use crate::metadata::Query;
use crate::metadata::runner::{Metadata, Package};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::Retire;
use fastgate_exec::process::capture::MAX_OUTPUT;
use fastgate_exec::process::drain::Watch;
use fastgate_run::contract::{RunCtx, SharedBuild};
use fastgate_run::judge::tool_error::ToolError;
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
    args.extend(query.words().into_iter().map(str::to_owned));
    args.push(build.manifest.clone());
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
                has_doctests: true,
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

/// The target's test binaries and the features they were built with: from its group's one build
/// when it has a group and that build reached the target's tests, else from a build of its own.
/// `funding` says how widely the run funds the target's builds beyond its own share.
pub(super) fn build(
    ctx: &RunCtx<'_>,
    settings: &RustBuild,
    planned: &super::Planned<'_>,
    (member, stream): (&super::pool::slots::Member, Option<&Stream<'_>>),
    funding: Option<&Funding>,
) -> fastgate_diag::Result<(Build, &'static str, Option<SharedBuild>)> {
    if let Some(group) = &settings.group {
        let built = super::group::build(ctx, settings, group, planned, (member, stream), funding)?;
        if let Some((built, shared_build)) = built {
            return Ok((built, GROUP, shared_build));
        }
        ctx.launcher
            .note("fastgate: building the target alone, with its own packages' features");
    }
    let funding = funding.and_then(Funding::outside_group);
    alone(ctx, settings, planned, (member, stream, funding)).map(|built| (built, ALONE, None))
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
) -> fastgate_diag::Result<Build> {
    let (metadata, deadline) = (planned.metadata, planned.deadline);
    let mut args = words(&["cargo", "test", "--no-run", "--message-format=json"]);
    args.extend(super::args::cargo_args(settings, "--profile"));
    args.extend(super::args::cargo_target_args(&settings.targets));
    let placed = super::args::test_command(ctx, args, planned.profile_config);
    let extra_env = super::shared::incremental_env_pair(planned.incremental_env);
    // Waiting for the folder's other funded builds is no build time.
    let funded = super::shared::funding::fund(ctx, (funding, None), member, deadline)?;
    let result = {
        let _compile = fastgate_base::trace::target_span("build_compile_link", ctx.target);
        ctx.launcher.building(|| {
            capture_streamed(
                ctx, &placed, &extra_env, funded, deadline, MAX_OUTPUT, stream,
            )
        })?
    };
    log_lines(ctx, &result.stderr);
    if result.end.killed {
        return Err(incomplete(ctx, "Cargo exceeded the Rust target deadline"));
    }
    let parsed = parse_build(ctx, &result.stdout)?;
    match (result.end.exit, parsed.finished) {
        (Some(0), Some(true)) => {}
        (Some(101), Some(false)) => {
            let error = parsed.first_error(|_| true).or_else(|| {
                compile_error::printed(&result.stderr, &|text| ctx.launcher.redact(text))
            });
            return Ok(Build::Failed(ToolError::explain(
                error,
                Diagnostic::error(
                    &code::TARGET_FAILED,
                    format!("target `{}`: Cargo failed to build the tests", ctx.target),
                ),
            )));
        }
        _ => {
            return Err(incomplete(
                ctx,
                "Cargo's build report and exit status did not agree",
            ));
        }
    }
    parsed.ready(ctx, metadata, stream.map(|stream| stream.quiet), deadline)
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

    /// Whether the binaries load Rust's dynamic runtime, which only a rustc call can place.
    pub(super) fn needs_runtime(&self, ctx: &RunCtx<'_>) -> bool {
        self.dynamic_runtime || prefers_dynamic(ctx)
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
    .any(|name| configured(ctx, name).is_some_and(|value| value.contains("prefer-dynamic")))
}

fn runtime_libdir(ctx: &RunCtx<'_>, deadline: Instant) -> fastgate_diag::Result<PathBuf> {
    let rustc = configured(ctx, "RUSTC").unwrap_or_else(|| "rustc".into());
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

fn configured(ctx: &RunCtx<'_>, name: &str) -> Option<String> {
    ctx.launcher
        .configured_environment(name)
        .map(str::to_owned)
        .or_else(|| {
            (!ctx.launcher.is_isolated())
                .then(|| std::env::var(name).ok())
                .flatten()
        })
}

#[derive(Default, Clone)]
pub(super) struct BuildMessages {
    pub finished: Option<bool>,
    pub artifacts: Vec<Artifact>,
    linked: BTreeSet<PathBuf>,
    dynamic_runtime: bool,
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

pub(super) fn parse_build(ctx: &RunCtx<'_>, bytes: &[u8]) -> fastgate_diag::Result<BuildMessages> {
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
                build.dynamic_runtime |= artifact
                    .target
                    .crate_types
                    .iter()
                    .any(|kind| kind == "dylib");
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
                        .linked
                        .extend(paths.iter().filter_map(Value::as_str).filter_map(|path| {
                            let path = path
                                .split_once('=')
                                .filter(|(kind, _)| {
                                    matches!(
                                        *kind,
                                        "native" | "dependency" | "crate" | "framework" | "all"
                                    )
                                })
                                .map_or(path, |(_, path)| path);
                            Path::new(path).is_absolute().then(|| PathBuf::from(path))
                        }));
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
        let mut build_paths = BTreeSet::new();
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
            let profile = if dir.file_name().is_some_and(|name| name == "deps") {
                dir.parent().ok_or_else(|| {
                    incomplete(ctx, "a Cargo test artifact has no profile directory")
                })?
            } else {
                dir
            };
            profiles.insert(profile.to_owned());
            build_paths.insert(profile.join("deps"));
            build_paths.insert(profile.to_owned());
            build_paths.insert(dir.to_owned());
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
            if tests.insert(id.clone(), (executable, package)).is_some() {
                return Err(incomplete(
                    ctx,
                    format!("Cargo gave two test executables for {id:?}"),
                ));
            }
        }
        // Cargo includes build-script search paths from the active output location.
        // Resolve both sides so a symlink under that tree cannot introduce a new search root.
        let approved: Vec<_> = profiles
            .iter()
            .filter_map(|path| fastgate_base::path::canonical(path).ok())
            .collect();
        build_paths.extend(
            self.linked
                .into_iter()
                .filter_map(|path| fastgate_base::path::canonical(path).ok())
                .filter(|path| approved.iter().any(|root| path.starts_with(root))),
        );
        build_paths.extend(runtime_libdir);
        let loader = loader_env(ctx, build_paths)?;
        tests
            .into_iter()
            .map(|(id, (executable, package))| {
                let cwd = package.cwd(ctx)?.to_owned();
                let mut env = loader.clone();
                env.extend([
                    ("CARGO_MANIFEST_DIR".into(), path_text(ctx, &cwd)?),
                    ("CARGO_PKG_NAME".into(), package.name.clone()),
                    ("CARGO_PKG_VERSION".into(), package.version.clone()),
                ]);
                for ((owner, name), path) in &tools {
                    if *owner == &package.id {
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

fn loader_env(
    ctx: &RunCtx<'_>,
    paths: BTreeSet<PathBuf>,
) -> fastgate_diag::Result<Vec<(String, String)>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let key = if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_FALLBACK_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let previous = ctx
        .launcher
        .configured_environment(key)
        .map(Into::into)
        .or_else(|| {
            (!ctx.launcher.is_isolated())
                .then(|| std::env::var_os(key))
                .flatten()
        });
    let combined = std::env::join_paths(
        paths.into_iter().chain(
            previous
                .as_ref()
                .into_iter()
                .flat_map(std::env::split_paths),
        ),
    )
    .map_err(|why| incomplete(ctx, format!("Cargo's loader paths are not usable: {why}")))?;
    let value = combined
        .into_string()
        .map_err(|_| incomplete(ctx, "Cargo's loader paths are not UTF-8"))?;
    Ok(vec![(key.to_owned(), value)])
}

pub(super) fn path_text(ctx: &RunCtx<'_>, path: &Path) -> fastgate_diag::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| incomplete(ctx, "Cargo provided a non-UTF-8 test path"))
}

/// Runs a Cargo command with `env` added to the target's variables and waits for its whole tree.
pub(super) fn capture(
    ctx: &RunCtx<'_>,
    args: &[String],
    env: &[(String, String)],
    deadline: Instant,
    bytes: usize,
) -> fastgate_diag::Result<Captured> {
    let result = super::lock_wait::watched(ctx, |watch| {
        ctx.launcher
            .run_bounded_watched(args, env, remaining(ctx, deadline)?, bytes, watch)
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
    let mut env = funded.env();
    env.extend_from_slice(extra_env);
    let Some(stream) = stream else {
        // `capture` ends in an error whenever Cargo's tree is not shown retired.
        let captured = capture(ctx, args, &env, deadline, bytes);
        if captured.is_err() {
            funded.keep();
        }
        return captured;
    };
    let result = super::lock_wait::watched(ctx, |watch| {
        ctx.launcher.run_bounded_streamed(
            args,
            &env,
            remaining(ctx, deadline)?,
            bytes,
            (std::sync::Arc::clone(&stream.watch), watch),
        )
    });
    let result = match result {
        Ok(result) => result,
        Err(why) => {
            funded.keep();
            return Err(why);
        }
    };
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
