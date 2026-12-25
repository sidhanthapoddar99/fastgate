//! The files of the checkout for whoever asks outside a target's key, such as a service that wants to
//! know whether it is still what it was. One process looks once: what is in a file is read anew at
//! each question, so only a file that is new since the process began is not known to it yet.

use fastgate_cache::files::Files;
use fastgate_cache::ordinary::Results;
use fastgate_diag::Diagnostic;
use fastgate_store::{Home, Located, ProjectId, Source};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// What this process found in the checkout of `loaded`, whose results lie in the home at `home`.
pub(super) fn files(loaded: &Loaded, home: &Path) -> Result<Arc<Files>, String> {
    static KNOWN: Mutex<BTreeMap<PathBuf, Arc<Files>>> = Mutex::new(BTreeMap::new());
    // Whoever comes second waits for the first look and does not make one of its own.
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(files) = known.get(&loaded.root) {
        return Ok(Arc::clone(files));
    }
    let files = Arc::new(look(loaded, home)?);
    known.insert(loaded.root.clone(), Arc::clone(&files));
    Ok(files)
}

fn look(loaded: &Loaded, home: &Path) -> Result<Files, String> {
    let told = |why: Box<Diagnostic>| why.cause;
    let located = Located {
        path: home.to_owned(),
        source: Source::Variable,
    };
    let home = Home::existing(&located).map_err(told)?;
    let home = home.ok_or("fastgate has no home yet")?;
    let repo = Repo::open(&loaded.root).map_err(told)?;
    let project = match loaded.config.project_id.as_deref() {
        Some(id) => ProjectId::explicit(id).map_err(told)?,
        None => ProjectId::from_git_common_dir(&repo.common_dir().map_err(told)?),
    };
    let store = Results::open_verdict(&home, &project).map_err(|why| why.0)?;
    let exclude = loaded.project.fastignore.prefixed(Path::new(&repo.prefix));
    Files::look(&repo, store.folder(), &exclude, super::snapshot::until()).map_err(|why| why.0)
}
