//! The way every call through the store goes, a compile or a link: a key from the tool, the
//! words, the variables and the call's own parts; under it the records of earlier calls; a hit
//! when every file one of them read still has its bytes and every look its answer. On a miss the
//! tool runs once, and its output is kept only when the race rule holds.

pub(crate) mod settled;

use crate::sharing::compile::looks::Looks;
use crate::sharing::compile::probe::FOLDER_VARIABLES;
use crate::sharing::store::clock::{self, Time};
use crate::sharing::store::index::{self, Hash, Index};
use crate::sharing::store::{Store, hex};
use serde::{Deserialize, Serialize};
use settled::Settled;
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Raised when what a key holds or a record means changes.
const FORMAT: u32 = 2;
/// The variables a compiler or a linker reads that change what it makes or says.
pub(crate) const KEYED: [&str; 11] = [
    "GCC_EXEC_PREFIX",
    "COMPILER_PATH",
    "LIBRARY_PATH",
    "SOURCE_DATE_EPOCH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "SDKROOT",
    "MACOSX_DEPLOYMENT_TARGET",
    "IPHONEOS_DEPLOYMENT_TARGET",
];
/// Variables that make a tool write other files or read other words.
const REFUSED: [&str; 4] = [
    "CCC_OVERRIDE_OPTIONS",
    "DEPENDENCIES_OUTPUT",
    "SUNPRO_DEPENDENCIES",
    "GCC_COMPARE_DEBUG",
];
/// The most records one key keeps.
const MOST_RECORDS: usize = 16;

/// Where one call runs.
pub(crate) struct At<'a> {
    pub store: &'a Store,
    /// The folder of the build, which holds the link to the checkout.
    pub folder: &'a Path,
    /// The folder of every build of the project.
    pub all: &'a Path,
    pub cwd: &'a Path,
    /// What tells the tool from every other.
    pub identity: &'a str,
    /// The variables the tool gets.
    pub env: &'a dyn Fn(&str) -> Option<OsString>,
}

/// What one call gave, and how it came about, in a word or two for the build's count.
pub(crate) struct Ended {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub how: String,
}

/// What one call read and made, under its key.
#[derive(Debug, Serialize, Deserialize)]
struct Record {
    output: String,
    mode: u32,
    /// The tool's list of what it read, as it wrote it, when the build reads that list.
    list: Option<String>,
    stdout: String,
    stderr: String,
    read: Vec<(String, String)>,
    looks: Looks,
}

/// What a call that ended well read.
pub(crate) struct Read {
    /// Each file, as the tool named it, with the hash of its bytes.
    pub files: Vec<(String, Hash)>,
    pub looks: Looks,
    /// The list a hit writes again, at [`Job::list`].
    pub list: Option<String>,
}

/// One kind of call through the store.
pub(crate) trait Job {
    /// The parts of the key beside the tool, the folder it runs in and the variables. Asked
    /// first, once.
    fn key(&self, at: &At<'_>, index: &mut Index, now: Time) -> Result<Vec<String>, String>;
    /// Whether what it makes names the build's own folder, so no other worktree may take it.
    fn local(&self, at: &At<'_>) -> bool;
    /// The words the tool runs with.
    fn words(&self) -> &[OsString];
    /// What it makes, from the folder it runs in.
    fn output(&self) -> &Path;
    /// Where a hit writes the kept list.
    fn list(&self) -> Option<&Path>;
    /// What a run that ended well read, each file checked by `settled`.
    fn read(&self, at: &At<'_>, index: &mut Index, settled: &mut Settled) -> Result<Read, String>;
}

/// Runs `job` with `tool`, from the store when it can. An error means nothing ran.
pub(crate) fn run(at: &At<'_>, tool: &OsStr, job: &dyn Job) -> Result<Ended, String> {
    if let Some(name) = REFUSED.iter().find(|name| (at.env)(name).is_some()) {
        return Err(format!("`{name}` is set"));
    }
    let now = clock::now(&at.store.tmp()).map_err(|why| format!("the store's clock: {why}"))?;
    let mut index = Index::load(at.store.dir());
    let parts = job.key(at, &mut index, now)?;
    let key = key(at, job, &parts);
    if let Some(ended) = hit(at, job, &key, &mut index, now) {
        at.store.keep_index(&index);
        return Ok(ended);
    }
    // One call of a key at a time, so the second takes the first one's output.
    let (_lock, waited) = at.store.lock(&key);
    let served = waited
        .then(|| hit(at, job, &key, &mut index, now))
        .flatten();
    let ended = match served {
        Some(ended) => ended,
        None => fresh(at, tool, job, &key, &mut index)?,
    };
    at.store.keep_index(&index);
    Ok(ended)
}

/// The key of a call. One that is local keys on the build's folder too.
fn key(at: &At<'_>, job: &dyn Job, parts: &[String]) -> Hash {
    let mut key = Sha256::new();
    let mut put = |text: &str| {
        key.update(text.as_bytes());
        key.update([0]);
    };
    put(&format!("fastgate store {FORMAT}"));
    put(at.identity);
    let cwd = at.cwd.strip_prefix(at.folder).unwrap_or(at.cwd);
    put(&cwd.display().to_string());
    parts.iter().for_each(|part| put(part));
    for name in KEYED.iter().chain(&FOLDER_VARIABLES) {
        put(&format!("{name}={:?}", (at.env)(name)));
    }
    if job.local(at) {
        put(&at.folder.display().to_string());
    }
    key.finalize().into()
}

/// The output of the first record under `key` that still fits, written where the call wants it.
fn hit(at: &At<'_>, job: &dyn Job, key: &Hash, index: &mut Index, now: Time) -> Option<Ended> {
    for record in at.store.records::<Record>(key) {
        let fits = record.read.iter().all(|(path, hash)| {
            let now = index.hash(&at.cwd.join(path), now);
            now.is_ok_and(|(now, _)| hex(&now) == *hash)
        });
        if !fits || !record.looks.hold(at.cwd) {
            continue;
        }
        let output = fastgate_base::hex::decode32(&record.output)?;
        let to = at.cwd.join(job.output());
        if !at.store.take(&output, &to, record.mode).ok()? {
            continue;
        }
        if let (Some(path), Some(list)) = (job.list(), &record.list) {
            // A rename, so a link at the list's place is replaced and not written through.
            crate::sharing::replace(&at.cwd.join(path), list.as_bytes()).ok()?;
        }
        return Some(Ended {
            code: Some(0),
            stdout: record.stdout.into_bytes(),
            stderr: record.stderr.into_bytes(),
            how: "hit".to_owned(),
        });
    }
    None
}

/// Runs the tool, and keeps its output when it may.
fn fresh(
    at: &At<'_>,
    tool: &OsStr,
    job: &dyn Job,
    key: &Hash,
    index: &mut Index,
) -> Result<Ended, String> {
    // The store may hold the old output through a hard link, and a tool may write in place.
    let _ = fs::remove_file(at.cwd.join(job.output()));
    let moment = clock::now(&at.store.tmp()).map_err(|why| format!("the store's clock: {why}"))?;
    let mut command = Command::new(tool);
    command.args(job.words()).current_dir(at.cwd);
    let output = fastgate_base::launch::output(&mut command)
        .map_err(|why| format!("the tool could not be started: {why}"))?;
    let how = match output.status.success() {
        false => "failed".to_owned(),
        true => {
            let mut settled = Settled::since(moment);
            let kept = keep(at, job, key, index, &mut settled, &output);
            kept.map_or_else(|why| format!("compiled: {why}"), |()| "kept".to_owned())
        }
    };
    Ok(Ended {
        code: output.status.code(),
        stdout: output.stdout,
        stderr: output.stderr,
        how,
    })
}

/// Keeps the output of a call that ended well, or says why it may not be kept.
fn keep(
    at: &At<'_>,
    job: &dyn Job,
    key: &Hash,
    index: &mut Index,
    settled: &mut Settled,
    output: &Output,
) -> Result<(), String> {
    let store = at.store.dir();
    let dev = fs::metadata(store).map_err(|why| why.to_string())?.dev();
    settled.local(store, dev)?;
    let read = job.read(at, index, settled)?;
    // A file put in a folder a look lists during the call would have been found.
    for folder in read.looks.listed() {
        settled.listing(&at.cwd.join(folder))?;
    }
    let text =
        |bytes: &[u8]| String::from_utf8(bytes.to_vec()).map_err(|_| "messages that are no text");
    let made = at.cwd.join(job.output());
    let (hash, _) = index::read(&made).map_err(|why| format!("the output: {why}"))?;
    let mode = fs::metadata(&made).map_err(|why| format!("the output: {why}"))?;
    at.store
        .put(&made, &hash)
        .map_err(|why| format!("the store: {why}"))?;
    let record = Record {
        output: hex(&hash),
        mode: mode.permissions().mode() & 0o7777,
        list: read.list,
        stdout: text(&output.stdout)?,
        stderr: text(&output.stderr)?,
        read: read
            .files
            .iter()
            .map(|(path, hash)| (path.clone(), hex(hash)))
            .collect(),
        looks: read.looks,
    };
    at.store
        .record(key, &record)
        .map_err(|why| format!("the store: {why}"))?;
    forget_oldest(at.store, key);
    Ok(())
}

/// The hash of one file the tool read, when it and every link on the way to it were settled
/// before the call began and it lies on a local file system. A file in another build folder is
/// refused unless the call is `local`, because another worktree would not find it.
pub(crate) fn file(
    at: &At<'_>,
    path: &str,
    local: bool,
    index: &mut Index,
    settled: &mut Settled,
) -> Result<Hash, String> {
    let given = Path::new(path);
    if !local && given.is_absolute() && given.starts_with(at.all) {
        return Err(format!("{path} lies in a build folder"));
    }
    let file = &at.cwd.join(given);
    settled.way(file)?;
    let (hash, id) = index
        .hash(file, settled.moment())
        .map_err(|why| format!("{path}: {why}"))?;
    settled.local(file, id.dev)?;
    if !id.settled(settled.moment()) {
        return Err(format!("{path} changed while it was read"));
    }
    Ok(hash)
}

/// Whether any of `words` names the build's own folder.
pub(crate) fn names_folder(at: &At<'_>, words: &[String]) -> bool {
    let folder = at.folder.to_string_lossy();
    words.iter().any(|word| word.contains(&*folder))
}

/// Removes the records of `key` past [`MOST_RECORDS`], the oldest first.
fn forget_oldest(store: &Store, key: &Hash) {
    let dir: PathBuf = store.dir().join("keys").join(hex(key));
    let entries = fs::read_dir(&dir).into_iter().flatten().flatten();
    let mut files: Vec<_> = entries
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    if files.len() <= MOST_RECORDS {
        return;
    }
    files.sort();
    for (_, path) in &files[..files.len() - MOST_RECORDS] {
        let _ = fs::remove_file(path);
    }
}
