//! Per-project audit inventories are advisory candidate sets, independent of live run evidence.

use fast_gate_config::Loaded;
use fast_gate_home::{Area, Home, ProjectId};
use fast_gate_observe::{Evidence, Input, RunIdentity, Unkeyable, VERSION, forbidden, probe};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const AREA: &str = "observed-v1";
const RECORD_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Audit {
    pub version: u32,
    pub commit: String,
    pub rules: String,
    #[serde(default)]
    pub clean_source: bool,
    pub recorded_at: u64,
    pub passed: bool,
    pub runs: Vec<Recording>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Recording {
    pub identity: RunIdentity,
    pub inputs: BTreeSet<Input>,
    pub unkeyable: BTreeSet<Unkeyable>,
    pub reads_git: bool,
    pub environment: BTreeSet<String>,
}

impl From<&Evidence> for Recording {
    fn from(evidence: &Evidence) -> Self {
        Self {
            identity: evidence.identity().clone(),
            inputs: evidence.inputs().clone(),
            unkeyable: evidence.unkeyable().clone(),
            reads_git: evidence.reads_git(),
            environment: evidence.declared_environment().clone(),
        }
    }
}

impl Audit {
    pub fn new(
        commit: String,
        rules: String,
        clean_source: bool,
        passed: bool,
        runs: &[Evidence],
    ) -> Self {
        Self {
            version: VERSION,
            commit,
            rules,
            clean_source,
            recorded_at: now(),
            passed,
            runs: runs.iter().map(Recording::from).collect(),
        }
    }

    /// Candidate age and configuration only. The strict check verifies source and environment.
    pub fn fresh(&self, rules: &str, max_age: u32, target: &str) -> bool {
        self.version == VERSION
            && self.rules == rules
            && now()
                .checked_sub(self.recorded_at)
                .is_some_and(|age| age <= u64::from(max_age))
            && !self.runs.is_empty()
            && self.runs.iter().all(|run| run.identity.target == target)
    }
}

pub(crate) fn stamp(loaded: &Loaded) -> String {
    let root = loaded.root.as_os_str().as_encoded_bytes();
    let run_paths: Vec<_> = loaded
        .config
        .runs
        .iter()
        .map(|(name, run)| {
            use fast_gate_config::RunKind;
            let cwd = run
                .cwd
                .as_ref()
                .map(|path| path.as_os_str().as_encoded_bytes());
            let cargo = match &run.kind {
                RunKind::CargoTest(runner) => Some((
                    runner.build.manifest.as_str(),
                    runner.build.target_dir.as_deref(),
                )),
                RunKind::Nextest(runner) => Some((
                    runner.build.manifest.as_str(),
                    runner.build.target_dir.as_deref(),
                )),
                _ => None,
            };
            (name, cwd, cargo)
        })
        .collect();
    let bytes = serde_json::to_vec(&(root, &loaded.project, run_paths))
        .expect("the effective project settings use JSON values");
    super::digest(&bytes)
}

pub(crate) fn save(
    home: &Home,
    project: &ProjectId,
    name: &str,
    audit: Audit,
    until: Instant,
) -> Result<Audit, String> {
    let (home, project, name) = (home.clone(), project.clone(), name.to_owned());
    probe::within(until, move || {
        publish(&home, &project, &name, &audit, until)?;
        Ok(audit)
    })
    .map_err(|why| super::verification::fault("publication", &why))?
}

fn publish(
    home: &Home,
    project: &ProjectId,
    name: &str,
    audit: &Audit,
    until: Instant,
) -> Result<(), String> {
    let (dir, _) = home.project_dir(Area::Runs, project).map_err(|d| d.cause)?;
    probe::remaining(until).map_err(|why| super::verification::fault("publication", &why))?;
    let dir = dir.join(AREA);
    let _ = fast_gate_home::entry_dir(&dir).map_err(|d| d.cause)?;
    let path = dir.join(format!("{name}.json"));
    let bytes = serde_json::to_vec(audit).map_err(|e| e.to_string())?;
    if bytes.len() > RECORD_LIMIT {
        return Err("the observed-input inventory exceeds its size limit".to_owned());
    }
    let written =
        fast_gate_home::atomic::write_before(&path, &bytes, until).map_err(|d| d.cause)?;
    if let fast_gate_home::atomic::Written::DurabilityUnknown(reason) = written {
        return Err(format!("the audit record could not be synced: {reason}"));
    }
    Ok(())
}

pub(crate) fn read(home: &Path, project: &ProjectId, name: &str) -> Result<Option<Audit>, String> {
    let path = path(home, project, name);
    let bytes = fast_gate_home::regular::read(&path, RECORD_LIMIT)
        .map_err(|e| format!("could not read audit for `{name}`: {e:?}"))?;
    let Some(bytes) = bytes else { return Ok(None) };
    let audit: Audit = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    for record in &audit.runs {
        if record.inputs.iter().any(|input| !relative(&input.path)) {
            return Err("the stored audit contains an invalid input path".to_owned());
        }
        if record
            .environment
            .iter()
            .any(|name| !fast_gate_observe::valid_environment_name(name))
        {
            return Err("the stored audit contains an invalid environment name".to_owned());
        }
    }
    Ok(Some(audit))
}

fn path(home: &Path, project: &ProjectId, name: &str) -> PathBuf {
    Area::Runs
        .path(home)
        .join(project.folder_name())
        .join(AREA)
        .join(format!("{name}.json"))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

fn relative(path: &Path) -> bool {
    !forbidden(path)
        && (path == Path::new(".")
            || !path.as_os_str().is_empty()
                && path
                    .components()
                    .all(|component| matches!(component, Component::Normal(_))))
}
