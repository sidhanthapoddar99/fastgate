//! One compile through the store. Its key adds the language, the words and the source's bytes
//! to what every call keys on. Its record holds every file the compiler's own list names and the
//! looks: for each name an `#include` asked for, which folders of the search held a file of that
//! name, so a new header that would now be found first is a miss.

use super::includes::{self, Includes};
use super::looks::{Looks, Read};
use super::probe::{self, FOLDER_VARIABLES};
use super::words::Call;
use crate::build::paths;
use crate::sharing::kept::{self, At, Ended, Job, settled::Settled};
use crate::sharing::store::clock::Time;
use crate::sharing::store::index::{Hash, Index};
use crate::sharing::store::{Store, hex};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::Path;

/// Compiles `call` with `compiler`, from the store when it can. An error means nothing ran.
pub(crate) fn compile(at: &At<'_>, compiler: &OsStr, call: &Call) -> Result<Ended, String> {
    let job = Compile {
        call,
        compiler,
        source: Cell::new(None),
    };
    kept::run(at, compiler, &job)
}

struct Compile<'a> {
    call: &'a Call,
    compiler: &'a OsStr,
    /// The hash of the source when the call began.
    source: Cell<Option<Hash>>,
}

impl Job for Compile<'_> {
    fn key(&self, at: &At<'_>, index: &mut Index, now: Time) -> Result<Vec<String>, String> {
        let call = self.call;
        let (source, _) = index
            .hash(&at.cwd.join(&call.source), now)
            .map_err(|why| format!("{}: {why}", call.source.display()))?;
        self.source.set(Some(source));
        let mut parts = vec!["compile".to_owned()];
        parts.push(call.lang.map_or("", |lang| lang.name()).to_owned());
        parts.extend(call.keyed.iter().cloned());
        parts.push(call.source.display().to_string());
        parts.push(hex(&source));
        Ok(parts)
    }

    /// An object with debug information names the folder it was compiled in.
    fn local(&self, at: &At<'_>) -> bool {
        self.call.debug || kept::names_folder(at, &self.call.keyed)
    }

    fn words(&self) -> &[OsString] {
        &self.call.words
    }

    fn output(&self) -> &Path {
        &self.call.object
    }

    fn list(&self) -> Option<&Path> {
        Some(&self.call.list)
    }

    fn read(
        &self,
        at: &At<'_>,
        index: &mut Index,
        settled: &mut Settled,
    ) -> Result<kept::Read, String> {
        let list = at.cwd.join(&self.call.list);
        let list = fs::read_to_string(list).map_err(|why| format!("no list: {why}"))?;
        let read = self.files(at, &list, index, settled)?;
        let looks = self.looks(at, &read)?;
        Ok(kept::Read {
            files: read
                .into_iter()
                .map(|(path, hash, _)| (path, hash))
                .collect(),
            looks,
            list: Some(list),
        })
    }
}

impl Compile<'_> {
    /// Every file the compiler's list names, with its hash and what it includes.
    fn files(
        &self,
        at: &At<'_>,
        list: &str,
        index: &mut Index,
        settled: &mut Settled,
    ) -> Result<Vec<(String, Hash, Includes)>, String> {
        // The compilers fall back to the clock for a value that is no number.
        let dated = (at.env)("SOURCE_DATE_EPOCH")
            .and_then(|value| value.to_str()?.parse::<u64>().ok())
            .is_some();
        let local = self.local(at);
        let mut read = Vec::new();
        let mut saw_source = false;
        for path in paths(list) {
            let hash = kept::file(at, &path, local, index, settled)?;
            if Path::new(&path) == self.call.source {
                saw_source = true;
                if Some(hash) != self.source.get() {
                    return Err("the source changed while it was compiled".to_owned());
                }
            }
            let includes = includes_of(at.store, &at.cwd.join(&path), &hash)?;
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

    /// Which folders held each name the files ask for.
    fn looks(&self, at: &At<'_>, read: &[(String, Hash, Includes)]) -> Result<Looks, String> {
        let own = probe::own(at, self.compiler, self.call)?;
        let mut folders = self.call.folders.clone();
        folders.extend(variable_folders(at.env));
        folders.extend(own.folders);
        let files: Vec<Read<'_>> = read
            .iter()
            .map(|(path, _, includes)| Read { path, includes })
            .collect();
        Ok(Looks::of(&files, folders, own.frameworks, at.cwd))
    }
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
    let part = |part: &str| match part.is_empty() {
        true => ".".to_owned(),
        false => part.to_owned(),
    };
    given
        .flat_map(|value| {
            value
                .to_string_lossy()
                .split(':')
                .map(part)
                .collect::<Vec<_>>()
        })
        .collect()
}

#[cfg(test)]
mod tests;
