mod rust;
pub(in crate::commands::run) use rust::RustInputs;

use fastgate_cache::{Unkeyable, declared};
use fastgate_config::{Loaded, RunKind};
use fastgate_observe::{ordinary::InputStamp, probe};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const CHECK_BUDGET: Duration = Duration::from_secs(2);

pub(in crate::commands::run) struct Declared {
    before: Vec<InputStamp>,
    search: OsString,
    cwd: PathBuf,
    tools: Vec<String>,
    targets: Vec<String>,
    extra: ExtraInputs,
}

#[derive(Clone, Default)]
pub(in crate::commands::run) struct ExtraInputs {
    pub required: Vec<PathBuf>,
    pub prepare_tools: Vec<declared::ToolSearch>,
    pub rust: Option<RustInputs>,
}

impl Declared {
    pub(in crate::commands::run) fn start(
        loaded: &Loaded,
        targets: &[&str],
        cwd: &Path,
        tools: Vec<String>,
        environment: &[(OsString, OsString)],
        prior: Vec<InputStamp>,
        extra: ExtraInputs,
    ) -> Result<Self, Unkeyable> {
        let search = declared::search(environment);
        let targets: Vec<_> = targets.iter().map(|name| (*name).to_owned()).collect();
        let before = collect(loaded, &targets, cwd, &tools, &search, prior, &extra)?;
        Ok(Self {
            before,
            search,
            cwd: cwd.to_owned(),
            tools,
            targets,
            extra,
        })
    }

    pub(in crate::commands::run) fn inputs(&self) -> &[InputStamp] {
        &self.before
    }

    pub(in crate::commands::run) fn finish(
        &self,
        loaded: &Loaded,
    ) -> Result<Vec<InputStamp>, String> {
        let after = collect(
            loaded,
            &self.targets,
            &self.cwd,
            &self.tools,
            &self.search,
            self.before.clone(),
            &self.extra,
        )
        .map_err(|why| why.0)?;
        if self.before != after {
            return Err("the declared inputs changed during the command".into());
        }
        Ok(after)
    }
}

fn collect(
    loaded: &Loaded,
    targets: &[String],
    cwd: &Path,
    tools: &[String],
    search: &std::ffi::OsStr,
    prior: Vec<InputStamp>,
    extra: &ExtraInputs,
) -> Result<Vec<InputStamp>, Unkeyable> {
    let until = Instant::now() + CHECK_BUDGET;
    let loaded = loaded.clone();
    let targets = targets.to_owned();
    let search = search.to_owned();
    let cwd = cwd.to_owned();
    let tools = tools.to_owned();
    let extra = extra.clone();
    probe::within(until, move || {
        if extra.required.iter().any(|path| {
            fastgate_observe::forbidden(path)
                || !path.symlink_metadata().is_ok_and(|meta| meta.is_file())
        }) {
            return Err(Unkeyable(
                "a needed prepare input is missing or is not a regular file".into(),
            ));
        }
        let rust = extra
            .rust
            .as_ref()
            .map(|rust| rust.paths(&loaded.root, &cwd, until))
            .transpose()?
            .unwrap_or_default();
        let configs = loaded
            .consulted_files
            .keys()
            .cloned()
            .chain(extra.required)
            .chain(rust)
            .collect::<Vec<_>>();
        let cache = &loaded.project.cache;
        let exclude = cache
            .exclude
            .iter()
            .map(|name| name.value.as_str())
            .collect::<Vec<_>>();
        let targets = targets.iter().map(String::as_str).collect::<BTreeSet<_>>();
        let protected_dirs = protected_directories(&loaded, &targets);
        declared::collect_run(
            &declared::Request {
                root: &loaded.root,
                cwd: &cwd,
                compiled: &loaded.compiled,
                targets,
                protected_dirs: &protected_dirs,
                tools: &tools,
                configs: &configs,
                search: &search,
                default_excludes: cache.default_excludes.value,
                exclude: &exclude,
            },
            &prior,
            until,
            &extra.prepare_tools,
        )
    })
    .map_err(|_| Unkeyable("the declared input check timed out".into()))?
}

fn protected_directories(loaded: &Loaded, targets: &BTreeSet<&str>) -> Vec<PathBuf> {
    let mut directories = Vec::new();
    for unit in declared::covered_units(&loaded.compiled, targets) {
        let Some(run) = loaded.config.runs.get(unit) else {
            continue;
        };
        directories.extend(run.cwd.iter().cloned());
        let build = match &run.kind {
            RunKind::Nextest(settings) => &settings.build,
            RunKind::CargoTest(settings) => &settings.build,
            _ => continue,
        };
        directories.extend(build.manifest_declared.parent().map(Path::to_owned));
    }
    directories
}
