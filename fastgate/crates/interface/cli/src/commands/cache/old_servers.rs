//! What the test database servers of older versions of fastgate left in a home: a folder with the
//! notes of each server, and the containers that still run. No command of this version uses them, so
//! nothing else would ever end them. The folder goes last, so a home without it has nothing left.

use super::old_builds::rest;
use fastgate_base::fs::erase;
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_base::launch::{self, Unanswered};
use fastgate_queue::Store;
use fastgate_store::{Area, Home};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The folder in the home. Each server had a folder of its own in it, made before its first container.
pub(crate) const FOLDER: &str = "db";
/// What the name of each container begins with.
pub(crate) const CONTAINERS: &str = "fastgate-pg-";
/// The labels of each container: the mark of the home that started it, and the name of its server.
const HOME_LABEL: &str = "fastgate.db.home";
const SERVER_LABEL: &str = "fastgate.db.identity";
/// What the queue's handle of such a container begins with. The home's mark comes after it.
const HANDLE: &str = "postgres";
/// How long Docker may take for one answer, and the most that is read of it.
const LIMIT: Duration = Duration::from_secs(5);
const MOST: u64 = 1 << 20;

/// Removes what is left in `home` of servers that no run holds, for as long as the time until
/// `until` reaches, and says in `said` what went or why it stays. Gives whether this is over for
/// today.
pub(super) fn clean(home: &Home, until: Instant, said: &mut Vec<String>) -> bool {
    let left = Left {
        folder: home.root().join(FOLDER),
        docker: &docker,
    };
    if !left.folder.is_dir() {
        return true;
    }
    let gone = left.clean(&|mark| give_back(home, mark), until);
    let over = gone.is_over();
    said.extend(gone.lines(&left.folder));
    over
}

/// What went, and what did not.
#[derive(Debug, Default)]
struct Gone {
    containers: usize,
    /// The time was up before the end.
    unfinished: bool,
    failed: Option<String>,
}

impl Gone {
    /// What failed once fails again a moment later, so it waits for another day.
    fn is_over(&self) -> bool {
        !self.unfinished || self.failed.is_some()
    }

    fn lines(self, folder: &Path) -> Vec<String> {
        let count = match self.containers {
            0 => None,
            1 => Some("1 container".to_owned()),
            count => Some(format!("{count} containers")),
        };
        let went = count.map(|count| {
            let rest = rest(!self.is_over());
            format!("removed {count} of test databases that an older fastgate started{rest}")
        });
        let stays = self.failed.map(|why| {
            format!(
                "could not remove the test databases that an older fastgate started, and the first \
                 run of another day tries again: {why}. Where Docker is no longer installed, delete \
                 {}",
                folder.display()
            )
        });
        went.into_iter().chain(stays).collect()
    }
}

/// A container of one of the servers.
#[derive(Debug, PartialEq, Eq)]
struct Container {
    id: String,
    name: String,
    server: String,
}

impl Container {
    /// The container in a line of `docker ps`. `None` for one that is no server's, and for one that
    /// Docker takes away already.
    fn read(line: &str) -> Option<Self> {
        let mut fields = line.split('\t').map(str::to_owned);
        let (id, name, server) = (fields.next()?, fields.next()?, fields.next()?);
        let removing = fields.next()? == "removing";
        let ours = name.starts_with(CONTAINERS) && is_server(&server) && !removing;
        ours.then_some(Self { id, name, server })
    }
}

/// Whether `name` is one that the servers had: 12 hex digits.
fn is_server(name: &str) -> bool {
    let hex = |byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    name.len() == 12 && name.bytes().all(hex)
}

/// What is left in one home, and how Docker is asked.
struct Left<'a> {
    folder: PathBuf,
    docker: &'a dyn Fn(&[&str]) -> Result<String, String>,
}

impl Left<'_> {
    /// `give_back` gets the home's mark once none of its containers is left.
    fn clean(&self, give_back: &dyn Fn(&str) -> fastgate_diag::Result<()>, until: Instant) -> Gone {
        let mut gone = Gone::default();
        if let Err(why) = self.clean_all(give_back, until, &mut gone) {
            gone.failed = Some(why);
        }
        gone
    }

    fn clean_all(
        &self,
        give_back: &dyn Fn(&str) -> fastgate_diag::Result<()>,
        until: Instant,
        gone: &mut Gone,
    ) -> Result<(), String> {
        let servers = self.servers()?;
        let (mut locks, mut held) = (Vec::new(), BTreeSet::new());
        for server in &servers {
            match self.lock(server)? {
                Some(lock) => locks.push(lock),
                None => {
                    held.insert(server.clone());
                }
            }
        }
        if !servers.is_empty() {
            if !self.end(&held, until, gone)? || !held.is_empty() {
                return Ok(());
            }
            give_back(&self.mark()).map_err(|why| why.cause)?;
        }
        erase::whole(&self.folder).map_err(|e| unusable(&self.folder, &e))
    }

    /// Removes the containers of every server that is not `held`, and says whether none is left. The
    /// caller has the locks of these servers, so none of them gets a new container meanwhile.
    fn end(
        &self,
        held: &BTreeSet<String>,
        until: Instant,
        gone: &mut Gone,
    ) -> Result<bool, String> {
        let free = || -> Result<Vec<Container>, String> {
            let mut containers = self.containers()?;
            containers.retain(|it| !held.contains(&it.server));
            Ok(containers)
        };
        let before = free()?;
        if before.is_empty() {
            return Ok(true);
        }
        let mut refused = None;
        for container in &before {
            if Instant::now() >= until {
                gone.unfinished = true;
                break;
            }
            let words = ["rm", "--force", "--volumes", container.id.as_str()];
            refused = refused.or((self.docker)(&words).err());
        }
        // Docker also fails to remove a container that has just ended by itself, so only a second
        // look says what is left.
        let after = free()?;
        gone.containers = before.len().saturating_sub(after.len());
        match (after.first(), refused) {
            (None, _) => Ok(true),
            (Some(_), Some(why)) => Err(why),
            (Some(_), None) if gone.unfinished => Ok(false),
            (Some(left), None) => Err(format!("Docker still has {}", left.name)),
        }
    }

    /// The servers that have a folder.
    fn servers(&self) -> Result<Vec<String>, String> {
        let unusable = |e| unusable(&self.folder, &e);
        let entries = match fs::read_dir(&self.folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(unusable(e)),
        };
        let mut servers = Vec::new();
        for entry in entries {
            let entry = entry.map_err(unusable)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_server(&name) && entry.file_type().map_err(unusable)?.is_dir() {
                servers.push(name);
            }
        }
        Ok(servers)
    }

    /// The lock of `server`. `None` when a run of an older fastgate has it, because its tests still
    /// use the server.
    fn lock(&self, server: &str) -> Result<Option<FileLock>, String> {
        let path = self.folder.join(server).join("lock");
        let file = open_lock_file(&path).map_err(|e| unusable(&path, &e))?;
        match FileLock::try_exclusive(file) {
            Ok(lock) => Ok(Some(lock)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(unusable(&path, &e)),
        }
    }

    /// The containers that this home started, whether they run or not.
    fn containers(&self) -> Result<Vec<Container>, String> {
        let ours = format!("label={HOME_LABEL}={}", self.mark());
        let server = format!("{{{{.Label \"{SERVER_LABEL}\"}}}}");
        let fields = ["{{.ID}}", "{{.Names}}", server.as_str(), "{{.State}}"].join("\t");
        let words = ["ps", "--all", "--no-trunc", "--filter", ours.as_str()];
        let said = (self.docker)(&[&words[..], &["--format", fields.as_str()]].concat())?;
        Ok(said.lines().filter_map(Container::read).collect())
    }

    /// What tells this home's containers from another home's.
    fn mark(&self) -> String {
        let path = self.folder.as_os_str().as_encoded_bytes();
        let mut mark = fastgate_base::hex::encode(Sha256::digest(path));
        mark.truncate(8);
        mark
    }
}

fn unusable(path: &Path, why: &io::Error) -> String {
    format!("{}: {why}", path.display())
}

/// Runs Docker with `words` and gives what it printed.
fn docker(words: &[&str]) -> Result<String, String> {
    let mut command = Command::new("docker");
    command
        .args(words)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let asked = format!("`docker {}`", words.first().unwrap_or(&""));
    match launch::bounded(&mut command, MOST, LIMIT) {
        Ok((status, said)) if status.success() => {
            String::from_utf8(said).map_err(|_| format!("{asked} printed something unreadable"))
        }
        Ok((status, _)) => Err(format!("{asked} failed ({status})")),
        Err(Unanswered::NotStarted) => Err("`docker` could not be started".to_owned()),
        Err(Unanswered::Late) => Err(format!("{asked} took over {} s", LIMIT.as_secs())),
        Err(_) => Err(format!("{asked} gave no answer")),
    }
}

/// Gives back the memory that the queue of `home` still counts for containers with the home's `mark`,
/// whose run is over. None of them is there any more.
fn give_back(home: &Home, mark: &str) -> fastgate_diag::Result<()> {
    match Store::existing(&home.path(Area::Queue))? {
        Some(store) => release(&store, mark),
        None => Ok(()),
    }
}

fn release(store: &Store, mark: &str) -> fastgate_diag::Result<()> {
    let ours = format!("{HANDLE}/{mark}/");
    for (owner, mut handles) in store.abandoned_services_matching(&ours)? {
        handles.retain(|handle| handle.starts_with(&ours));
        store.services_retired(&owner, &handles)?;
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
