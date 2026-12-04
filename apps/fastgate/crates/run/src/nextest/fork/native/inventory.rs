//! Build and list the Rust inventory, or rehydrate one already listed by the producer.

use super::super::{profile, wire};
use super::width_plan;
use crate::folder::Folder;
use crate::nextest::args;
use fastgate_config::project::RunIgnored;
use fastgate_process::process::capture::MAX_OUTPUT;
use nextest_runner::cargo_config::{CargoConfigs, EnvironmentMap, TargetTriple};
use nextest_runner::config::core::EvaluatableProfile;
use nextest_runner::double_spawn::DoubleSpawnInfo;
use nextest_runner::filtering::{Filterset, FiltersetKind, KnownGroups, ParseContext};
use nextest_runner::list::{BinaryList, RustTestArtifact, TestExecuteContext, TestList};
use nextest_runner::managed::Managed;
use nextest_runner::path_map::PathMapper;
use nextest_runner::platform::BuildPlatforms;
use nextest_runner::run_mode::NextestRunMode;
use nextest_runner::target_runner::TargetRunner;
use nextest_runner::test_filter::{FilterBound, TestFilter, TestFilterPatterns};
use nextest_runner::{PackageGraph, ReportUuid, Utf8Path, metadata::TestListSummary};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(in crate::nextest::fork) struct Setup<'a> {
    cargo: &'a CargoConfigs,
    pub(super) graph: &'a PackageGraph,
    pub(in crate::nextest::fork) profile: &'a EvaluatableProfile<'a>,
    pub(in crate::nextest::fork) launch: &'a TestExecuteContext<'a>,
    filter: &'a TestFilter,
    platforms: BuildPlatforms,
    pub(super) warning: Option<String>,
    pub(in crate::nextest::fork) runtime_policy: Option<[u8; 32]>,
    pub(super) runtime_policy_spent: Duration,
}

pub(super) fn with_setup<T>(
    folder: &Folder,
    request: &wire::Request,
    metadata: &str,
    run_id: ReportUuid,
    run: impl FnOnce(Setup<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let cwd = std::env::current_dir().map_err(|why| why.to_string())?;
    let cwd = Utf8Path::from_path(&cwd).ok_or("the Cargo working directory is not UTF-8")?;
    let cargo =
        CargoConfigs::from_cwd(cwd, std::iter::empty::<&str>()).map_err(|why| why.to_string())?;
    let platforms = platforms(&cargo)?;
    let graph = PackageGraph::from_json(metadata).map_err(|why| why.to_string())?;
    let parse = ParseContext::new(&graph);
    let runtime = request.case_recording.as_ref().is_some_and(|recording| {
        recording.mode == crate::contract::RustCaseMode::RetiredExecutables
    });
    let policy = || {
        runtime
            .then(|| profile::runtime_policy(folder, graph.workspace().root(), request))
            .flatten()
    };
    let started = Instant::now();
    let runtime_policy = policy();
    let before = started.elapsed();
    let (config, version_env_vars, warning) =
        profile::load(folder, graph.workspace().root(), &parse)?;
    let started = Instant::now();
    let runtime_policy = runtime_policy.filter(|proof| policy().as_ref() == Some(proof));
    let runtime_policy_spent = if runtime {
        before + started.elapsed()
    } else {
        Duration::ZERO
    };
    let profile = config
        .profile(args::PROFILE)
        .map_err(|why| why.to_string())?;
    let filter = test_filter(request, &parse, &profile.known_groups())?;
    let profile = profile.apply_build_platforms(&platforms);
    let launch = TestExecuteContext {
        run_id,
        version_env_vars: &version_env_vars,
        profile_name: args::PROFILE,
        double_spawn: &DoubleSpawnInfo::disabled(),
        target_runner: &TargetRunner::new(&cargo, &platforms).map_err(|why| why.to_string())?,
    };
    run(Setup {
        cargo: &cargo,
        graph: &graph,
        profile: &profile,
        launch: &launch,
        filter: &filter,
        platforms,
        warning,
        runtime_policy,
        runtime_policy_spent,
    })
}

pub(in crate::nextest::fork) struct Discovery<T> {
    pub inventory: TestListSummary,
    pub snapshots: T,
    pub children: Vec<(u32, PathBuf)>,
}

pub(in crate::nextest::fork) fn discover<T>(
    folder: &Folder,
    request: &wire::Request,
    metadata: &str,
    messages: &str,
    run_id: ReportUuid,
    until: Instant,
    before: impl FnOnce(Vec<PathBuf>) -> T,
) -> Result<Discovery<T>, String> {
    let (_, width) = width_plan(request)?;
    let children = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&children);
    let managed = Managed::for_discovery(
        until,
        request.case_cap,
        MAX_OUTPUT,
        std::env::var(fastgate_queue::LEASE_ENV).ok(),
    )
    .with_discovery_observer(move |pid, image| {
        if let Ok(mut children) = observed.lock() {
            children.push((pid, image));
        }
    });
    let (inventory, snapshots) = with_setup(folder, request, metadata, run_id, |setup| {
        let build = Build::from_messages(messages, &setup)?;
        let snapshot = before(build.paths().into_iter().collect());
        let cases = build.list(&setup, width as usize, &managed)?;
        Ok((cases.to_summary(), snapshot))
    })?;
    let children = std::mem::take(
        &mut *children
            .lock()
            .map_err(|_| "Rust discovery lost its child list")?,
    );
    Ok(Discovery {
        inventory,
        snapshots,
        children,
    })
}

pub(super) struct Build<'a> {
    artifacts: Vec<RustTestArtifact<'a>>,
    meta: nextest_runner::list::RustBuildMeta<nextest_runner::list::TestListState>,
}

impl<'a> Build<'a> {
    pub(super) fn from_messages(
        messages: impl AsRef<[u8]>,
        setup: &Setup<'a>,
    ) -> Result<Self, String> {
        let binaries = BinaryList::from_messages(
            Cursor::new(messages.as_ref()),
            setup.graph,
            setup.platforms.clone(),
        )
        .map_err(|why| why.to_string())?;
        let binaries = Arc::new(binaries);
        let map = PathMapper::noop();
        let meta = binaries.rust_build_meta.map_paths(&map);
        let artifacts =
            RustTestArtifact::from_binary_list(setup.graph, binaries, &meta, &map, None)
                .map_err(|why| why.to_string())?;
        Ok(Self { artifacts, meta })
    }

    pub(super) fn paths(&self) -> std::collections::BTreeSet<PathBuf> {
        self.artifacts
            .iter()
            .flat_map(|artifact| {
                std::iter::once(&artifact.binary_path)
                    .chain(artifact.non_test_binaries.iter().map(|(_, path)| path))
            })
            .map(|path| path.as_std_path().to_owned())
            .collect()
    }

    pub(super) fn list(
        self,
        setup: &Setup<'a>,
        width: usize,
        managed: &Managed,
    ) -> Result<TestList<'a>, String> {
        TestList::new(
            setup.launch,
            self.artifacts,
            self.meta,
            setup.filter,
            None,
            setup.graph.workspace().root().to_owned(),
            EnvironmentMap::new(setup.cargo),
            setup.profile,
            FilterBound::DefaultSet,
            width,
            managed,
        )
        .map_err(|why| match std::error::Error::source(&why) {
            Some(detail) => format!("could not list native test cases: {why} ({detail})"),
            None => format!("could not list native test cases: {why}"),
        })
    }

    pub(super) fn replay(
        self,
        setup: &Setup<'a>,
        summary: &TestListSummary,
    ) -> Result<TestList<'a>, String> {
        TestList::from_prepared(
            setup.graph,
            summary,
            NextestRunMode::Test,
            self.artifacts,
            self.meta,
            EnvironmentMap::new(setup.cargo),
        )
    }
}

fn platforms(cargo: &CargoConfigs) -> Result<BuildPlatforms, String> {
    let platforms = BuildPlatforms::new_with_no_target()
        .map_err(|why| format!("could not find the host platform: {why}"))?;
    if TargetTriple::find(cargo, None, &platforms.host.platform)
        .map_err(|why| format!("could not discover Cargo's target platform: {why}"))?
        .is_some()
    {
        return Err("the bundled runner requires a native Cargo build without build.target".into());
    }
    Ok(platforms)
}

fn test_filter(
    request: &wire::Request,
    parse: &ParseContext<'_>,
    groups: &KnownGroups,
) -> Result<TestFilter, String> {
    use nextest_runner::test_filter::RunIgnored as Vendored;
    let pattern = args::expression(request.config_filter.as_deref(), None);
    let expression = Filterset::parse(pattern, parse, FiltersetKind::Test, groups)
        .map_err(|why| format!("invalid nextest filterset: {why:?}"))?;
    let ignored = match request.run_ignored {
        RunIgnored::Default => Vendored::Default,
        RunIgnored::Only => Vendored::Only,
        RunIgnored::All => Vendored::All,
    };
    TestFilter::new(
        NextestRunMode::Test,
        ignored,
        TestFilterPatterns::default(),
        vec![expression],
    )
    .map_err(|why| why.to_string())
}
