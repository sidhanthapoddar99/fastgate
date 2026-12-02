use fast_gate_cache::{Unkeyable, declared};
use fast_gate_config::Loaded;
use fast_gate_observe::{ordinary::InputStamp, probe};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const CHECK_BUDGET: Duration = Duration::from_secs(2);

pub(in crate::commands) struct Declared {
    before: Vec<InputStamp>,
    search: OsString,
    cwd: PathBuf,
    tools: Vec<String>,
    extra: Vec<PathBuf>,
}

impl Declared {
    pub(in crate::commands) fn start(
        loaded: &Loaded,
        target: &str,
        cwd: &Path,
        tools: Vec<String>,
        environment: &[(OsString, OsString)],
        prior: Vec<InputStamp>,
    ) -> Result<Self, Unkeyable> {
        Self::start_with(loaded, target, cwd, tools, environment, prior, Vec::new())
    }

    pub(in crate::commands) fn start_with(
        loaded: &Loaded,
        target: &str,
        cwd: &Path,
        tools: Vec<String>,
        environment: &[(OsString, OsString)],
        prior: Vec<InputStamp>,
        extra: Vec<PathBuf>,
    ) -> Result<Self, Unkeyable> {
        let search = declared::search(environment);
        let before = collect(loaded, target, cwd, &tools, &search, prior, &extra)?;
        Ok(Self {
            before,
            search,
            cwd: cwd.to_owned(),
            tools,
            extra,
        })
    }

    pub(in crate::commands) fn inputs(&self) -> &[InputStamp] {
        &self.before
    }

    pub(in crate::commands) fn finish(
        &self,
        loaded: &Loaded,
        target: &str,
    ) -> Result<Vec<InputStamp>, String> {
        let after = collect(
            loaded,
            target,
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
    target: &str,
    cwd: &Path,
    tools: &[String],
    search: &std::ffi::OsStr,
    prior: Vec<InputStamp>,
    extra: &[PathBuf],
) -> Result<Vec<InputStamp>, Unkeyable> {
    let until = Instant::now() + CHECK_BUDGET;
    let loaded = loaded.clone();
    let target = target.to_owned();
    let search = search.to_owned();
    let cwd = cwd.to_owned();
    let tools = tools.to_owned();
    let extra = extra.to_owned();
    probe::within(until, move || {
        let configs = loaded.consulted_files.keys().cloned().chain(extra).collect::<Vec<_>>();
        declared::collect(
            &declared::Request {
                root: &loaded.root,
                cwd: &cwd,
                compiled: &loaded.compiled,
                targets: BTreeSet::from([target.as_str()]),
                tools: &tools,
                configs: &configs,
                search: &search,
            },
            &prior,
            until,
        )
    })
    .map_err(|_| Unkeyable("the declared input check timed out".into()))?
}
