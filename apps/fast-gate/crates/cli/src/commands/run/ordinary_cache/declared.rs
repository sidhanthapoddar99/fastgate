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

pub(in crate::commands::run) struct Declared {
    before: Vec<InputStamp>,
    search: OsString,
    cwd: PathBuf,
    tools: Vec<String>,
}

impl Declared {
    pub(in crate::commands::run) fn start(
        loaded: &Loaded,
        target: &str,
        cwd: &Path,
        tools: Vec<String>,
        environment: &[(OsString, OsString)],
        prior: Vec<InputStamp>,
    ) -> Result<Self, Unkeyable> {
        let search = declared::search(environment);
        let before = collect(loaded, target, cwd, &tools, &search, prior)?;
        Ok(Self {
            before,
            search,
            cwd: cwd.to_owned(),
            tools,
        })
    }

    pub(in crate::commands::run) fn inputs(&self) -> &[InputStamp] {
        &self.before
    }

    pub(in crate::commands::run) fn finish(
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
) -> Result<Vec<InputStamp>, Unkeyable> {
    let until = Instant::now() + CHECK_BUDGET;
    let loaded = loaded.clone();
    let target = target.to_owned();
    let search = search.to_owned();
    let cwd = cwd.to_owned();
    let tools = tools.to_owned();
    probe::within(until, move || {
        let configs = loaded.consulted_files.keys().cloned().collect::<Vec<_>>();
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
