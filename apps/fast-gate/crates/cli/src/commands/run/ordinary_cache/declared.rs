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
    targets: Vec<String>,
    extra: Vec<PathBuf>,
}

impl Declared {
    pub(in crate::commands::run) fn start(
        loaded: &Loaded,
        targets: &[&str],
        cwd: &Path,
        tools: Vec<String>,
        environment: &[(OsString, OsString)],
        prior: Vec<InputStamp>,
        extra: Vec<PathBuf>,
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
    extra: &[PathBuf],
) -> Result<Vec<InputStamp>, Unkeyable> {
    let until = Instant::now() + CHECK_BUDGET;
    let loaded = loaded.clone();
    let targets = targets.to_owned();
    let search = search.to_owned();
    let cwd = cwd.to_owned();
    let tools = tools.to_owned();
    let extra = extra.to_owned();
    probe::within(until, move || {
        if extra.iter().any(|path| {
            fast_gate_observe::forbidden(path)
                || !path.symlink_metadata().is_ok_and(|meta| meta.is_file())
        }) {
            return Err(Unkeyable(
                "a needed prepare input is missing or is not a regular file".into(),
            ));
        }
        let configs = loaded
            .consulted_files
            .keys()
            .cloned()
            .chain(extra)
            .collect::<Vec<_>>();
        declared::collect(
            &declared::Request {
                root: &loaded.root,
                cwd: &cwd,
                compiled: &loaded.compiled,
                targets: targets.iter().map(String::as_str).collect::<BTreeSet<_>>(),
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
