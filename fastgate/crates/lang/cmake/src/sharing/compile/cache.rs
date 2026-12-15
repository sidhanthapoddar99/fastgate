//! One compile through the store: a key from the compiler, the words, the variables and the
//! source; under it the records of earlier compiles; a hit when every file one of them read still
//! has its bytes and every look its answer. On a miss the compiler runs once, and its object is
//! kept only when the race rule holds.

use super::includes::{self, Includes};
use super::looks::{Looks, Read};
use super::probe::{self, FOLDER_VARIABLES};
use super::settled::Settled;
use super::words::Call;
use crate::build::paths;
use crate::sharing::store::clock::{self, Time};
use crate::sharing::store::index::{self, Hash, Index};
use crate::sharing::store::{Store, hex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Raised when what a key holds or a record means changes.
const FORMAT: u32 = 1;
/// The variables a compiler reads that change its object, its messages or where it looks.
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
/// Variables that make a compiler write other files or read other words.
pub(crate) const REFUSED: [&str; 4] = [
    "CCC_OVERRIDE_OPTIONS",
    "DEPENDENCIES_OUTPUT",
    "SUNPRO_DEPENDENCIES",
    "GCC_COMPARE_DEBUG",
];
/// The most records one key keeps.
const MOST_RECORDS: usize = 16;

/// Where one compile runs.
pub(crate) struct At<'a> {
    pub store: &'a Store,
    /// The folder of the build, which holds the link to the checkout.
    pub folder: &'a Path,
    /// The folder of every build of the project.
    pub all: &'a Path,
    pub cwd: &'a Path,
    /// What tells the compiler from every other.
    pub identity: &'a str,
    /// The variables the compiler gets.
    pub env: &'a dyn Fn(&str) -> Option<OsString>,
}

/// What one compile gave, and how it came about, in a word or two for the build's count.
pub(crate) struct Ended {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub how: String,
}

/// What one compile read and made, under its key.
#[derive(Debug, Serialize, Deserialize)]
struct Record {
    object: String,
    /// The compiler's list of what it read, as it wrote it.
    list: String,
    stdout: String,
    stderr: String,
    read: Vec<(String, String)>,
    looks: Looks,
}

/// Compiles `call` with `compiler`, from the store when it can. An error means nothing ran.
pub(crate) fn compile(at: &At<'_>, compiler: &OsStr, call: &Call) -> Result<Ended, String> {
    if let Some(name) = REFUSED.iter().find(|name| (at.env)(name).is_some()) {
        return Err(format!("`{name}` is set"));
    }
    let now = clock::now(&at.store.tmp()).map_err(|why| format!("the store's clock: {why}"))?;
    let mut index = Index::load(at.store.dir());
    let (source, _) = index
        .hash(&at.cwd.join(&call.source), now)
        .map_err(|why| format!("{}: {why}", call.source.display()))?;
    let key = key(at, call, &source);
    if let Some(ended) = hit(at, call, &key, &mut index, now) {
        index.keep(at.store.dir());
        return Ok(ended);
    }
    // One compile of a key at a time, so the second call takes the first one's object.
    let (_lock, waited) = at.store.lock(&key);
    let served = waited
        .then(|| hit(at, call, &key, &mut index, now))
        .flatten();
    let ended = match served {
        Some(ended) => ended,
        None => fresh(at, compiler, call, (&key, &source), &mut index)?,
    };
    index.keep(at.store.dir());
    Ok(ended)
}

/// What a compile is kept by: its key, and the hash of its source when the call began.
type Made<'a> = (&'a Hash, &'a Hash);

/// Runs the compiler, and keeps its object when it may.
fn fresh(
    at: &At<'_>,
    compiler: &OsStr,
    call: &Call,
    made: Made<'_>,
    index: &mut Index,
) -> Result<Ended, String> {
    let _ = fs::remove_file(at.cwd.join(&call.object));
    let moment = clock::now(&at.store.tmp()).map_err(|why| format!("the store's clock: {why}"))?;
    let mut command = Command::new(compiler);
    command.args(&call.words).current_dir(at.cwd);
    let output = fastgate_base::launch::output(&mut command)
        .map_err(|why| format!("the compiler could not be started: {why}"))?;
    let how = match output.status.success() {
        false => "failed".to_owned(),
        true => {
            let mut settled = Settled::since(moment);
            let kept = keep(at, compiler, call, made, index, &mut settled, &output);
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

/// The key of a compile. A compile whose words name the build's own folder, or whose object
/// names it as debug information does, keys on that folder too, so no other worktree takes it.
fn key(at: &At<'_>, call: &Call, source: &Hash) -> Hash {
    let mut key = Sha256::new();
    let mut put = |text: &str| {
        key.update(text.as_bytes());
        key.update([0]);
    };
    put(&format!("fastgate compile {FORMAT}"));
    put(at.identity);
    put(call.lang.map_or("", |lang| lang.name()));
    let cwd = at.cwd.strip_prefix(at.folder).unwrap_or(at.cwd);
    put(&cwd.display().to_string());
    call.keyed.iter().for_each(|word| put(word));
    for name in KEYED.iter().chain(&FOLDER_VARIABLES) {
        put(&format!("{name}={:?}", (at.env)(name)));
    }
    put(&call.source.display().to_string());
    put(&hex(source));
    let folder = at.folder.display().to_string();
    if call.debug || call.keyed.iter().any(|word| word.contains(&folder)) {
        put(&folder);
    }
    key.finalize().into()
}

/// The object of the first record under `key` that still fits, written where the call wants it.
fn hit(at: &At<'_>, call: &Call, key: &Hash, index: &mut Index, now: Time) -> Option<Ended> {
    for record in at.store.records::<Record>(key) {
        let fits = record.read.iter().all(|(path, hash)| {
            let now = index.hash(&at.cwd.join(path), now);
            now.is_ok_and(|(now, _)| hex(&now) == *hash)
        });
        if !fits || !record.looks.hold(at.cwd) {
            continue;
        }
        let object = fastgate_base::hex::decode32(&record.object)?;
        if !at.store.take(&object, &at.cwd.join(&call.object)).ok()? {
            continue;
        }
        // A rename, so a link at the list's place is replaced and not written through.
        crate::sharing::replace(&at.cwd.join(&call.list), record.list.as_bytes()).ok()?;
        return Some(Ended {
            code: Some(0),
            stdout: record.stdout.into_bytes(),
            stderr: record.stderr.into_bytes(),
            how: "hit".to_owned(),
        });
    }
    None
}

/// Keeps the object of a compile that ended well, or says why it may not be kept.
fn keep(
    at: &At<'_>,
    compiler: &OsStr,
    call: &Call,
    (key, source): Made<'_>,
    index: &mut Index,
    settled: &mut Settled,
    output: &Output,
) -> Result<(), String> {
    let list =
        fs::read_to_string(at.cwd.join(&call.list)).map_err(|why| format!("no list: {why}"))?;
    let store = at.store.dir();
    let dev = fs::metadata(store).map_err(|why| why.to_string())?.dev();
    settled.local(store, dev)?;
    let read = read(at, call, &list, source, index, settled)?;
    let looks = looks(at, compiler, call, &read, settled)?;
    let text =
        |bytes: &[u8]| String::from_utf8(bytes.to_vec()).map_err(|_| "messages that are no text");
    let made = at.cwd.join(&call.object);
    let (object, _) = index::read(&made).map_err(|why| format!("the object: {why}"))?;
    at.store
        .put(&made, &object)
        .map_err(|why| format!("the store: {why}"))?;
    let record = Record {
        object: hex(&object),
        list,
        stdout: text(&output.stdout)?,
        stderr: text(&output.stderr)?,
        read: read
            .iter()
            .map(|(path, hash, _)| (path.clone(), hex(hash)))
            .collect(),
        looks,
    };
    at.store
        .record(key, &record)
        .map_err(|why| format!("the store: {why}"))?;
    forget_oldest(at.store, key);
    Ok(())
}

/// Which folders held each name the files ask for. Every folder it lists must be settled too,
/// or a header put there during the compile would be missed.
fn looks(
    at: &At<'_>,
    compiler: &OsStr,
    call: &Call,
    read: &[(String, Hash, Includes)],
    settled: &mut Settled,
) -> Result<Looks, String> {
    let own = probe::own(at, compiler, call)?;
    let mut folders = call.folders.clone();
    folders.extend(variable_folders(at.env));
    folders.extend(own.folders);
    let files: Vec<Read<'_>> = read
        .iter()
        .map(|(path, _, includes)| Read { path, includes })
        .collect();
    let looks = Looks::of(&files, folders, own.frameworks, at.cwd);
    for folder in looks.listed() {
        settled.listing(&at.cwd.join(folder))?;
    }
    Ok(looks)
}

/// Every file the compiler's list names, with its hash and what it includes, each checked by the
/// race rule.
fn read(
    at: &At<'_>,
    call: &Call,
    list: &str,
    source: &Hash,
    index: &mut Index,
    settled: &mut Settled,
) -> Result<Vec<(String, Hash, Includes)>, String> {
    // The compilers fall back to the clock for a value that is no number.
    let dated = (at.env)("SOURCE_DATE_EPOCH")
        .and_then(|value| value.to_str()?.parse::<u64>().ok())
        .is_some();
    let local = call.debug
        || call
            .keyed
            .iter()
            .any(|word| word.contains(&*at.folder.to_string_lossy()));
    let mut read = Vec::new();
    let mut saw_source = false;
    for path in paths(list) {
        let given = Path::new(&path);
        if !local && given.is_absolute() && given.starts_with(at.all) {
            return Err(format!("{path} lies in a build folder"));
        }
        let (hash, includes) = one(at, &path, index, settled)?;
        if given == call.source {
            saw_source = true;
            if hash != *source {
                return Err("the source changed while it was compiled".to_owned());
            }
        }
        if includes.timestamp || (includes.date && !dated) {
            return Err(format!("{path} names the moment of the compile"));
        }
        if includes.asked_computed {
            return Err(format!("{path} asks for a file by a name a macro gives"));
        }
        read.push((path, hash, includes));
    }
    match saw_source {
        true => Ok(read),
        false => Err("the list does not name the source".to_owned()),
    }
}

/// The hash of one file the compiler read, and what it includes, when it was settled before the
/// compile began.
fn one(
    at: &At<'_>,
    path: &str,
    index: &mut Index,
    settled: &mut Settled,
) -> Result<(Hash, Includes), String> {
    let file = &at.cwd.join(path);
    settled.way(file)?;
    let (hash, id) = index
        .hash(file, settled.moment())
        .map_err(|why| format!("{path}: {why}"))?;
    settled.local(file, id.dev)?;
    if !id.settled(settled.moment()) {
        return Err(format!("{path} changed while it was compiled"));
    }
    Ok((hash, includes_of(at.store, file, &hash)?))
}

/// What the file at `path`, whose bytes have the hash `hash`, includes.
fn includes_of(store: &Store, path: &Path, hash: &Hash) -> Result<Includes, String> {
    if let Some(known) = store.read("includes", hash) {
        return Ok(known);
    }
    let bytes = fs::read(path).map_err(|why| format!("{}: {why}", path.display()))?;
    if <Hash>::from(Sha256::digest(&bytes)) != *hash {
        return Err(format!("{} changed while it was compiled", path.display()));
    }
    let found = includes::scan(&bytes);
    store.write("includes", hash, &found);
    Ok(found)
}

/// The folders the compiler's variables add. An empty part names the folder it runs in.
fn variable_folders(env: &dyn Fn(&str) -> Option<OsString>) -> Vec<String> {
    let given = FOLDER_VARIABLES.iter().filter_map(|name| env(name));
    let parts: Vec<String> = given
        .flat_map(|value| {
            let value = value.to_string_lossy().into_owned();
            value
                .split(':')
                .map(|part| {
                    if part.is_empty() {
                        ".".to_owned()
                    } else {
                        part.to_owned()
                    }
                })
                .collect::<Vec<_>>()
        })
        .collect();
    parts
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

#[cfg(test)]
mod tests;
