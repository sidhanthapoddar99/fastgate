use fast_gate_cache::{Unkeyable, declared};
use fast_gate_config::{Loaded, RunKind};
use fast_gate_observe::{ordinary::InputStamp, probe};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    time::{Duration, Instant},
};

const CHECK_BUDGET: Duration = Duration::from_secs(2);

pub(super) struct Declared {
    before: Vec<InputStamp>,
    search: OsString,
}

impl Declared {
    pub(super) fn start(
        loaded: &Loaded,
        target: &str,
        environment: &[(OsString, OsString)],
        prior: Vec<InputStamp>,
    ) -> Result<Self, Unkeyable> {
        let search = declared::search(environment);
        let before = collect(loaded, target, &search, prior)?;
        Ok(Self { before, search })
    }

    pub(super) fn inputs(&self) -> &[InputStamp] {
        &self.before
    }

    pub(super) fn finish(&self, loaded: &Loaded, target: &str) -> Result<Vec<InputStamp>, String> {
        let after =
            collect(loaded, target, &self.search, self.before.clone()).map_err(|why| why.0)?;
        if self.before != after {
            return Err("the declared inputs changed during the command".into());
        }
        Ok(after)
    }
}

fn collect(
    loaded: &Loaded,
    target: &str,
    search: &std::ffi::OsStr,
    prior: Vec<InputStamp>,
) -> Result<Vec<InputStamp>, Unkeyable> {
    let until = Instant::now() + CHECK_BUDGET;
    let loaded = loaded.clone();
    let target = target.to_owned();
    let search = search.to_owned();
    probe::within(until, move || {
        let run = &loaded.config.runs[&target];
        let RunKind::Command { argv, .. } = &run.kind else {
            return Err(Unkeyable(
                "declared command tools could not be mapped".into(),
            ));
        };
        let tools = argv
            .first()
            .into_iter()
            .chain(run.wrap.first())
            .cloned()
            .collect::<Vec<_>>();
        let configs = loaded.consulted_files.keys().cloned().collect::<Vec<_>>();
        declared::collect(
            &declared::Request {
                root: &loaded.root,
                cwd: run.cwd.as_deref().unwrap_or(&loaded.root),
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
