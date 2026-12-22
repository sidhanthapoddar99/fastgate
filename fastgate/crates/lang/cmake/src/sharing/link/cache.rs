//! One link through the store. Its key adds the words to what every call keys on. The linker
//! writes the list of every file it opened through `--dependency-file`, and the record holds them
//! with the looks for each library: which folders of the search held a file of that name, so a
//! new library that would now be found first is a miss.

use super::words::{Call, library};
use crate::build::paths;
use crate::sharing::compile::looks::Looks;
use crate::sharing::kept::{self, At, Ended, Job, KEYED, settled::Settled};
use crate::sharing::store::Store;
use crate::sharing::store::clock::Time;
use crate::sharing::store::index::{Hash, Index};
use fastgate_base::time::unique;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Links `call` with `linker`, from the store when it can. An error means nothing ran.
pub(crate) fn link(at: &At<'_>, linker: &OsStr, call: &Call) -> Result<Ended, String> {
    let searched = searched(at, linker, call)?;
    let name = call
        .output
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let list = at
        .cwd
        .join(&call.output)
        .with_file_name(format!(".{name}.{}.d", unique()));
    let mut words = call.words.clone();
    words.push(format!("-Wl,--dependency-file={}", list.display()).into());
    let job = Link {
        call,
        words,
        list: list.clone(),
        searched,
    };
    let ended = kept::run(at, linker, &job);
    let _ = fs::remove_file(&list);
    ended
}

/// Variables only a linker reads that change the program it makes.
const LINK_KEYED: [&str; 4] = ["LD_RUN_PATH", "LD_LIBRARY_PATH", "LDEMULATION", "GNUTARGET"];
/// Variables that make a linker write another file, or run a program the key cannot see change.
const LINK_REFUSED: [&str; 3] = ["LLD_REPRODUCE", "MOLD_REPRO", "COLLECT_LTO_WRAPPER"];

struct Link<'a> {
    call: &'a Call,
    /// The call's words, and the one that asks the linker for its list.
    words: Vec<OsString>,
    list: PathBuf,
    /// The folders the driver itself searches for libraries.
    searched: Vec<String>,
}

impl Job for Link<'_> {
    fn key(&self, at: &At<'_>, _: &mut Index, _: Time) -> Result<Vec<String>, String> {
        if let Some(name) = LINK_REFUSED.iter().find(|name| (at.env)(name).is_some()) {
            return Err(format!("`{name}` is set"));
        }
        let words = self
            .call
            .words
            .iter()
            .map(|word| word.to_string_lossy().into_owned());
        let variables = LINK_KEYED.map(|name| format!("{name}={:?}", (at.env)(name)));
        Ok(["link".to_owned()]
            .into_iter()
            .chain(words)
            .chain(variables)
            .collect())
    }

    fn local(&self, at: &At<'_>) -> bool {
        let words: Vec<String> = self
            .call
            .words
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        kept::names_folder(at, &words)
    }

    fn words(&self) -> &[OsString] {
        &self.words
    }

    fn output(&self) -> &Path {
        &self.call.output
    }

    fn list(&self) -> Option<&Path> {
        None
    }

    fn read(
        &self,
        at: &At<'_>,
        index: &mut Index,
        settled: &mut Settled,
    ) -> Result<kept::Read, String> {
        let list = fs::read_to_string(&self.list).map_err(|why| format!("no list: {why}"))?;
        let local = self.local(at);
        let mut files = Vec::new();
        let mut names: BTreeSet<String> = self.call.names.iter().cloned().collect();
        let mut own = Vec::new();
        for path in paths(&list) {
            if Path::new(&path) == self.call.output {
                continue;
            }
            let hash = kept::file(at, &path, local, index, settled)?;
            own.extend(own_folders(at, &path, &hash)?);
            files.push((path.clone(), hash));
            names.extend(found_as(&path));
        }
        if files.is_empty() {
            return Err("the linker's list names no file".to_owned());
        }
        let mut folders = self.call.folders.clone();
        folders.extend(self.call.loader.iter().cloned());
        folders.extend(loader_folders(at.env)?);
        folders.extend(own);
        folders.extend(self.searched.iter().cloned());
        let looks = Looks::names(folders, names, at.cwd);
        Ok(kept::Read {
            files,
            looks,
            list: None,
        })
    }
}

/// The folders where the linker looks for the libraries that the shared library at `path`, whose
/// bytes have the hash `hash`, needs: its own runpath. `$ORIGIN` is the folder of `path`, as GNU
/// ld fills it in, and for a link to the library also the folder the link leads to, as another
/// linker may. A runpath with another sign the linker fills in, such as `$LIB`, names a folder the
/// store cannot follow.
fn own_folders(at: &At<'_>, path: &str, hash: &Hash) -> Result<Vec<String>, String> {
    if !(path.ends_with(".so") || path.contains(".so.")) {
        return Ok(Vec::new());
    }
    let file = at.cwd.join(path);
    let bytes = fs::read(&file).map_err(|why| format!("{path}: {why}"))?;
    if <Hash>::from(Sha256::digest(&bytes)) != *hash {
        return Err(format!("{path} changed while it was read"));
    }
    let words = super::elf::runpaths(&bytes).map_err(|why| format!("{path}: {why}"))?;
    let mut origins = vec![folder_of(Path::new(path))];
    if words.iter().any(|word| word.contains("ORIGIN")) {
        let real = fs::canonicalize(&file).map_err(|why| format!("{path}: {why}"))?;
        origins.push(folder_of(&real));
        origins.dedup();
    }
    let mut folders = Vec::new();
    for origin in &origins {
        for word in &words {
            let word = word.replace("${ORIGIN}", origin).replace("$ORIGIN", origin);
            folders.push(match word.as_str() {
                "" => ".".to_owned(),
                word if word.contains('$') => {
                    return Err(format!("{path} names a folder the linker fills in"));
                }
                _ => word,
            });
        }
    }
    folders.dedup();
    Ok(folders)
}

/// The folder that holds `path`, as the linker names it.
fn folder_of(path: &Path) -> String {
    let folder = path.parent().map(|folder| folder.display().to_string());
    folder
        .filter(|folder| !folder.is_empty())
        .unwrap_or(".".to_owned())
}

/// The folders where the linker looks for a library that another one needs, by the loader
/// variables. An empty part is the folder the linker runs in, and a part with a sign the linker
/// fills in names a folder the store cannot follow.
fn loader_folders(env: &dyn Fn(&str) -> Option<OsString>) -> Result<Vec<String>, String> {
    let values = ["LD_RUN_PATH", "LD_LIBRARY_PATH"]
        .into_iter()
        .filter_map(env);
    let parts = |value: OsString| -> Vec<String> {
        let value = value.to_string_lossy().into_owned();
        let part = |part: &str| match part.is_empty() {
            true => ".".to_owned(),
            false => part.to_owned(),
        };
        value.split(':').map(part).collect()
    };
    let all: Vec<String> = values.flat_map(parts).collect();
    match all.iter().any(|part| part.contains('$')) {
        true => Err("a loader variable names a folder the linker fills in".to_owned()),
        false => Ok(all),
    }
}

/// The names a file the linker opened could have been found by in another folder: its own, and
/// for a library, those its `-l` name looks for.
fn found_as(path: &str) -> Vec<String> {
    let name = Path::new(path)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let Some(stem) = name.strip_prefix("lib") else {
        return vec![name.into_owned()];
    };
    let stem = stem.split(".so").next().unwrap_or(stem);
    let stem = stem.strip_suffix(".a").unwrap_or(stem);
    let mut names = library(stem);
    names.push(name.into_owned());
    names
}

/// What the driver says of its own search for libraries, kept for its identity, its words and the
/// variables it reads.
#[derive(Serialize, Deserialize)]
struct Searched {
    folders: Vec<String>,
}

/// The folders the driver searches for libraries. A linker that writes no list of what it opened
/// cannot be checked, so the store does not take its links.
fn searched(at: &At<'_>, linker: &OsStr, call: &Call) -> Result<Vec<String>, String> {
    let mut key = Sha256::new();
    key.update(format!("link probe\0{}\0{:?}", at.identity, call.probe));
    for name in KEYED {
        key.update(format!("\0{name}={:?}", (at.env)(name)));
    }
    let key: Hash = key.finalize().into();
    if let Some(known) = at.store.read::<Searched>("probes", &key) {
        return Ok(known.folders);
    }
    lists(at.store, linker, &call.probe)?;
    let said = ask(Command::new(linker)
        .args(&call.probe)
        .arg("-print-search-dirs"))?;
    let line = said
        .lines()
        .find_map(|line| line.strip_prefix("libraries: ="));
    let line = line.ok_or("the driver names no folders of libraries")?;
    let folders: Vec<String> = line
        .split(':')
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect();
    at.store.write(
        "probes",
        &key,
        &Searched {
            folders: folders.clone(),
        },
    );
    Ok(folders)
}

/// Links a small program, to see that the linker writes the list of what it opened.
fn lists(store: &Store, linker: &OsStr, probe: &[String]) -> Result<(), String> {
    let dir = store.tmp().join(format!("link.{}", unique()));
    fs::create_dir_all(&dir).map_err(|why| why.to_string())?;
    let source = dir.join("probe.c");
    let written = fs::write(&source, "int main(void) { return 0; }\n");
    let list = dir.join("probe.d");
    let linked = written.map_err(|why| why.to_string()).and_then(|()| {
        let mut command = Command::new(linker);
        command
            .args(probe)
            .args(["-x", "c"])
            .arg(&source)
            .arg("-o")
            .arg(dir.join("probe"));
        command.arg(format!("-Wl,--dependency-file={}", list.display()));
        ask(&mut command)
    });
    let listed = fs::read_to_string(&list).is_ok_and(|text| !paths(&text).is_empty());
    let _ = fs::remove_dir_all(&dir);
    linked?;
    match listed {
        true => Ok(()),
        false => Err("the linker writes no list of what it opened".to_owned()),
    }
}

/// What `command` printed. It must succeed.
fn ask(command: &mut Command) -> Result<String, String> {
    let output = fastgate_base::launch::output(command.env("LC_ALL", "C"))
        .map_err(|why| format!("the driver could not be asked: {why}"))?;
    match output.status.success() {
        true => Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
        false => Err("the driver could not link a small program".to_owned()),
    }
}

#[cfg(test)]
mod tests;
