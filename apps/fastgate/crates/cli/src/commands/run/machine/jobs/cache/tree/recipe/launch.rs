//! Identify the initial executable and the interpreter paths available for pre-launch enrolment.

use super::environment::Variables;
use fastgate_observe::{QuestionLog, executable_interpreter};
use fastgate_tree::forbidden;
use rustix::fs::{Access, AtFlags, CWD, accessat};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    path::{Path, PathBuf},
};

pub(super) struct Launch {
    pub program: PathBuf,
    pub enrol: Vec<PathBuf>,
}

impl Launch {
    pub(super) fn new(
        wrap: &[String],
        argv: &[String],
        cwd: &Path,
        environment: &Variables,
    ) -> Result<Self, String> {
        let name = wrap
            .first()
            .or_else(|| argv.first())
            .ok_or("the test command has no executable")?;
        let program = resolve(cwd, name, environment)?;
        let enrol = known_inputs(&program)?;
        Ok(Self { program, enrol })
    }
}

fn resolve(cwd: &Path, name: &str, environment: &Variables) -> Result<PathBuf, String> {
    if name.contains('/') {
        let path = cwd.join(name);
        return candidate(&path)?
            .ok_or_else(|| "the configured test launcher is unavailable".into());
    }
    let search = environment
        .get(OsStr::new("PATH"))
        .ok_or("the test command has no verified PATH")?;
    for folder in std::env::split_paths(search) {
        if let Some(path) = candidate(&cwd.join(folder).join(name))? {
            return Ok(path);
        }
    }
    Err("the configured test launcher is unavailable in PATH".into())
}

fn candidate(path: &Path) -> Result<Option<PathBuf>, String> {
    let path: PathBuf = path.components().collect();
    if forbidden(&path) {
        return Err("the test launch would search a private path".into());
    }
    let physical = match path.canonicalize() {
        Ok(path) => path,
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(why) if why.raw_os_error() == Some(rustix::io::Errno::NOTDIR.raw_os_error()) => {
            return Ok(None);
        }
        Err(_) => return Err("a test launcher search path could not be resolved".into()),
    };
    if forbidden(&physical) {
        return Err("the test launch resolves through a private path".into());
    }
    Ok(
        (physical.is_file() && accessat(CWD, &path, Access::EXEC_OK, AtFlags::EACCESS).is_ok())
            .then_some(path),
    )
}

fn known_inputs(program: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut path = program.to_owned();
    for _ in 0..8 {
        if !path.is_absolute() || forbidden(&path) {
            return Err("the test launcher interpreter has no verifiable path".into());
        }
        let physical = path
            .canonicalize()
            .map_err(|_| "the test launcher changed during preparation")?;
        if forbidden(&physical) {
            return Err("the test launcher interpreter resolves through a private path".into());
        }
        if !visited.insert(physical.clone()) {
            return Err("the test launcher interpreter chain repeats a path".into());
        }
        paths.insert(path);
        paths.insert(physical.clone());
        let Some(next) = executable_interpreter(&physical)
            .map_err(|_| "the test launcher interpreter could not be read")?
        else {
            return Ok(paths.into_iter().collect());
        };
        path = next;
    }
    Err("the test launcher interpreter chain exceeded its limit".into())
}

pub(super) fn recorded_program(log: &QuestionLog) -> Option<PathBuf> {
    let exec = log.recorded_payload_exec()?;
    Some(
        exec.base
            .directory()
            .join(&exec.path)
            .components()
            .collect(),
    )
}
