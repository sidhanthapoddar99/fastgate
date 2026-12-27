//! What a service is made of, and which of its files changed.
use super::{Env, definition};
use crate::session::resources::proof;
use fastgate_base::fs::inspect::{self, Identity};
use fastgate_workspace::config::{Loaded, keys::service::ServiceDef};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How long the look at all files of a service may take.
const LOOK: Duration = Duration::from_secs(60);

/// The variables of this shell that the project lets through.
pub(super) fn kept(service: &ServiceDef) -> Env {
    let kept = service.keep.iter();
    kept.filter_map(|name| Some((name.clone(), std::env::var(name).ok()?)))
        .collect()
}

/// Everything that a running service was made of, as one digest: its lines, the files they read, the
/// variables they see and the services it depends on. Two checkouts with the same answer can share
/// it.
pub fn service_content(loaded: &Loaded, name: &str, home: &Path) -> Result<String, String> {
    content(loaded, name, home, &mut Vec::new(), false)
}

/// This service actually served a borrower. A reservation alone says nothing about CPU use.
pub(in crate::session::resources) fn served(
    loaded: &Loaded,
    name: &str,
    home: &Path,
) -> Result<String, String> {
    content(loaded, name, home, &mut Vec::new(), true)
}

fn content(
    loaded: &Loaded,
    name: &str,
    home: &Path,
    open: &mut Vec<String>,
    used: bool,
) -> Result<String, String> {
    let service = definition(loaded, name)?;
    if open.iter().any(|outer| outer == name) {
        return Err(format!("`{}` waits for itself", service.name));
    }
    open.push(name.to_owned());
    let spec = &loaded.project.resource[name].value;
    let before = service.depends_on.iter();
    let before = before.map(|other| content(loaded, &other.value, home, open, used));
    let before = before.collect::<Result<Vec<_>, _>>()?;
    open.pop();
    let root = &loaded.root;
    let until = Instant::now() + LOOK;
    let (files, container) = files(loaded, name, home, until)?;
    let _span = (used && container)
        .then(|| fastgate_base::trace::span(fastgate_base::trace::CONTAINER_SERVICE));
    let files = proof::fingerprint(root, files, until, None)?;
    let place = (!service.writes.is_empty()).then_some(root);
    let all = (
        "service/1",
        spec.made(),
        loaded.resource_memory(name),
        kept(service),
        files,
        before,
        place,
    );
    let bytes = serde_json::to_vec(&all).map_err(|_| "cannot tell what a service is made of")?;
    Ok(fastgate_base::hex::encode(Sha256::digest(bytes)))
}

/// The files that count for the service `name`: what it reads, what its commands name, and the
/// scripts behind them.
fn files(
    loaded: &Loaded,
    name: &str,
    home: &Path,
    until: Instant,
) -> Result<(BTreeSet<PathBuf>, bool), String> {
    let (root, spec) = (&loaded.root, &loaded.project.resource[name].value);
    let private = crate::resource_command::private_area(root, home);
    let reads = spec.input_patterns(root);
    let read = fastgate_cache::declared::explicit_inputs(root, &reads, until, private.as_deref());
    let mut files = read.map_err(|why| why.0)?;
    let vars = spec.bindings();
    files.extend(crate::verdict_cache::resource_names(root, spec, &vars));
    files.extend(crate::verdict_cache::service_folders(loaded, spec)?);
    let (scripts, container) = crate::verdict_cache::service_files(loaded, name)?;
    files.extend(scripts);
    Ok((files, container))
}

/// The files that count for a service, as they were at one moment.
pub(in crate::session::resources) struct Files(BTreeMap<PathBuf, Option<Identity>>);

impl Files {
    pub(in crate::session::resources) fn now(
        loaded: &Loaded,
        name: &str,
        home: &Path,
    ) -> Result<Self, String> {
        let (files, _) = files(loaded, name, home, Instant::now() + LOOK)?;
        let each = files.into_iter().map(|file| {
            let there = inspect::identity(&loaded.root, &file).ok().flatten();
            (file, there)
        });
        Ok(Self(each.collect()))
    }

    /// Which of them changed since, came or went, and the way out. A service with such a file is
    /// another one than the one that started.
    pub(in crate::session::resources) fn changed(
        &self,
        loaded: &Loaded,
        name: &str,
        home: &Path,
    ) -> Option<String> {
        let now = Self::now(loaded, name, home).ok()?;
        let there = |all: &Self, file: &PathBuf| all.0.get(file).cloned().flatten();
        let all: BTreeSet<_> = self.0.keys().chain(now.0.keys()).collect();
        let all = all.into_iter();
        let mut changed = all.filter(|file| there(self, file) != there(&now, file));
        let file = changed.next()?.display();
        let more = match changed.count() {
            0 => String::new(),
            more => format!(" (and {more} more)"),
        };
        let service = &definition(loaded, name).ok()?.name;
        Some(format!(
            "`{file}`{more} counts as a file of the service `{service}`, and it changed while the \
             commands of the service ran. If one of them writes it, name it in `writes`. If not, \
             run again"
        ))
    }
}
