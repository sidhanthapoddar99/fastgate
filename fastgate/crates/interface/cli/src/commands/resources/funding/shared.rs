//! One running service for all who want the same. It is known by what it was made of, so every
//! group, run and worktree with the same lines and files comes to the same name.
use super::service_id;
use fastgate_base::fs::flock::{FileLock, open_private_lock};
use fastgate_base::sync::lock;
use fastgate_queue::{Lease, Store};
use fastgate_store::Home;
use fastgate_workspace::config::Loaded;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Mutex;

type Result<T> = std::result::Result<T, String>;

/// How many letters of a service's name say what it is. The others say what it was made of.
const START: usize = 16;

pub(in crate::commands::resources) struct Sharing<'a> {
    loaded: &'a Loaded,
    name: &'a str,
    made: String,
}

impl<'a> Sharing<'a> {
    /// `None` when `name` is no service of the project's own files.
    pub(in crate::commands::resources) fn of(
        loaded: &'a Loaded,
        name: &'a str,
    ) -> Option<Result<Self>> {
        let made = loaded.project.resource.get(name)?.value.made();
        let made = made.ok_or_else(|| "cannot tell what a service is made of".to_owned());
        Some(made.map(|made| Self { loaded, name, made }))
    }

    /// The start of the name, which stays the same when a file of the service changes.
    fn start(&self, store: &Store, project: &str, scope: (&Path, &str)) -> Result<String> {
        let mut id = service_id(store, project, scope, &self.made, 0)?;
        id.truncate(START);
        Ok(id)
    }

    /// A generation and every copy pinned to it must agree on the exact charge.
    pub(in crate::commands::resources) fn reservation<'l>(
        &self,
        lease: &'l Lease,
        project: &str,
        scope: (&Path, &str),
        bytes: u64,
    ) -> Result<Option<(&'l str, u64)>> {
        let start = self.start(lease.store(), project, scope)?;
        let asked = &lease.record().ticket.ask.shared_memory;
        Ok(asked.iter().find_map(|(id, size)| {
            (id.starts_with(&start)
                && lease
                    .record()
                    .ticket
                    .ask
                    .services
                    .get(id)
                    .map_or(*size, |s| s.limit)
                    == bytes)
                .then_some((id.as_str(), *size))
        }))
    }

    /// The name of the running service that this run may use. Where all who use it at once would
    /// change the same data, the run holds one alone until it ends: a free one, or one more.
    pub(super) fn reserve(
        &self,
        store: &Store,
        project: &str,
        scope: (&Path, &str),
        bytes: u64,
    ) -> Result<String> {
        let start = self.start(store, project, scope)?;
        let home = fastgate_store::locate().and_then(|at| Home::existing(&at));
        let home = home.map_err(|why| why.cause)?;
        let home = home.ok_or("fastgate has no home yet")?;
        let content = fastgate_run::session::service_content(self.loaded, self.name, home.root())?;
        let id = |number: u32| {
            let of = format!("{content} {bytes} {number}");
            let rest = fastgate_base::hex::encode(Sha256::digest(of));
            format!("{start}{}", &rest[..rest.len() - START])
        };
        if self.loaded.project.resource[self.name]
            .value
            .copies_itself()
        {
            return Ok(id(0));
        }
        let folder = store.kept().join("services-used-alone");
        std::fs::create_dir_all(&folder).map_err(|_| "cannot note who uses a service alone")?;
        (0..)
            .map(id)
            .find_map(|id| {
                alone(&folder.join(&id))
                    .map(|free| free.then_some(id))
                    .transpose()
            })
            .ok_or("no service is free")?
    }
}

/// Holds the service of the lock file `path` until this process ends, unless another run has it.
fn alone(path: &Path) -> Result<bool> {
    static HELD: Mutex<Vec<(std::path::PathBuf, FileLock)>> = Mutex::new(Vec::new());
    let mut held = lock(&HELD);
    if held.iter().any(|(known, _)| known == path) {
        return Ok(true);
    }
    let file = open_private_lock(path, "the note of who uses a service is no plain file")
        .map_err(|_| "cannot note who uses a service alone")?;
    let Ok(lock) = FileLock::try_exclusive(file) else {
        return Ok(false);
    };
    held.push((path.to_owned(), lock));
    Ok(true)
}
