//! Keep Cargo's normal disk tree. A compiler started under Cargo's build lock can use a
//! private copy of its own incremental sessions instead. A lost cache needs no repair in
//! the checkout, and a plain Cargo invocation still sees the last disk sessions.

#[cfg(test)]
mod nested;
mod seed;

use super::{Config, Entry, cargo_config, free_choice, namespace, namespace_key, rust_build};
use fastgate_base::fs::{atomic, memory, size};
use fastgate_queue::builds::Cache;
use fastgate_workspace::config::Run;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

pub(super) const WRAPPER: &str = "fastgate-incremental-rustc";
const CREDIT: &str = "copy-credit";

/// The different disk seeds the run's targets can use.
pub struct Seeds(BTreeSet<(PathBuf, PathBuf)>);

/// The cold build leaves rustc a disk seed. Skip even the queue claim until a seed exists.
pub fn available(root: &Path, runs: &[&Run]) -> Result<Seeds, String> {
    let mut last = "this run has no private Cargo build".to_owned();
    let mut seeds = BTreeSet::new();
    for run in runs {
        match source(root, run) {
            Ok(pair) => {
                seeds.insert(pair);
            }
            Err(why) => last = why,
        }
    }
    if seeds.is_empty() {
        return Err(last);
    }
    Ok(Seeds(seeds))
}

impl Seeds {
    /// Size the disk state once per cache fill, outside the queue locks. This is a hint
    /// for the reservation only. Every actual copy spends its measured bytes.
    pub fn start(self, mut cache: Cache) -> Result<Cache, String> {
        if let Err(reason) = self.reserve(&mut cache) {
            cache.decline().map_err(|e| e.to_string())?;
            return Err(reason);
        }
        Ok(cache)
    }

    fn reserve(self, cache: &mut Cache) -> Result<(), String> {
        let mut needed = 0_u64;
        for (workspace, src) in self.0 {
            let name = cache.directory().join(namespace_key(&workspace, &src));
            let bytes = match size::read(&name) {
                Some(bytes) => bytes,
                None => {
                    let bytes = size::allocated(&src).map_err(|e| e.to_string())?;
                    size::set(&name, bytes).map_err(|e| e.to_string())?;
                    bytes
                }
            };
            needed = needed.saturating_add(bytes);
        }
        cache.reserve_for_load(needed).map_err(|e| e.to_string())?;
        begin(cache.directory(), cache.growth())
    }
}

/// One counter for all workspaces and compilers sharing the pinned checkout. Leave room
/// for rustc's next generation as well as the copies.
fn begin(dir: &Path, growth: u64) -> Result<(), String> {
    let bytes = (growth / 2).to_le_bytes();
    atomic::write_unflushed(&dir.join(CREDIT), &bytes).map_err(|error| error.cause)
}

fn source(root: &Path, run: &Run) -> Result<(PathBuf, PathBuf), String> {
    let (config, workspace) = free_choice(root, run)?;
    if rust_build(run).is_some_and(|build| build.profile.is_some()) || custom(&config, run) {
        return Err("Cargo has a custom profile or compiler".into());
    }
    let src = workspace.join("target/debug/incremental");
    if !directory(&src, false) || !fs::read_dir(&src).is_ok_and(|mut d| d.next().is_some()) {
        return Err("the first build keeps its incremental files on disk for recovery".into());
    }
    Ok((workspace, src))
}

fn custom(config: &Config, run: &Run) -> bool {
    ["rustc", "rustc-wrapper", "rustc-workspace-wrapper"]
        .iter()
        .any(|key| {
            let var = key.to_uppercase().replace('-', "_");
            config.unshared.contains_key(*key)
                || [format!("CARGO_BUILD_{var}"), var].iter().any(|name| {
                    config.variables.contains_key(name)
                        || cargo_config::env(&run.env, name).is_some()
                })
        })
}

pub(super) fn prepare(
    root: &Path,
    run: &Run,
    cache: &Path,
    entry: Entry,
) -> Result<PathBuf, String> {
    let (workspace, src) = source(root, run)?;
    let dir = namespace(cache, &workspace, &src, entry)?;
    if !directory(&dir, true) {
        return Err("the private incremental folder is unavailable".into());
    }
    let exe = fastgate_base::own_program::startable().map_err(|e| e.to_string())?;
    let link = dir.join(WRAPPER);
    if fs::read_link(&link).as_ref().ok() != Some(&exe) {
        install(&dir, &link, &exe)
            .map_err(|e| format!("cannot prepare the compiler wrapper: {e}"))?;
    }
    Ok(dir)
}

fn install(dir: &Path, link: &Path, exe: &Path) -> io::Result<()> {
    let stage = tempfile::tempdir_in(dir)?;
    let temporary = stage.path().join(WRAPPER);
    symlink(exe, &temporary)?;
    fs::rename(temporary, link)
}

fn directory(dir: &Path, ram: bool) -> bool {
    dir.symlink_metadata().is_ok_and(|meta| {
        meta.is_dir()
            && meta.uid() == rustix::process::geteuid().as_raw()
            && (!ram || (meta.mode() & 0o077 == 0 && memory::in_ram(dir)))
    }) && dir.canonicalize().is_ok_and(|path| path == dir)
}

/// Cargo invokes our executable through the checkout's wrapper link. Replace the process
/// with exactly the compiler Cargo chose, preserving jobserver descriptors and its exit.
pub fn stand_in_for_rustc() -> Option<ExitCode> {
    let mut argv = std::env::args_os();
    let wrapper = PathBuf::from(argv.next()?);
    if wrapper.file_name()? != WRAPPER {
        return None;
    }
    let compiler = argv.next()?;
    let mut words: Vec<_> = argv.collect();
    if let Some(manifest) = std::env::var_os("CARGO_MANIFEST_DIR") {
        redirect(wrapper.parent()?, Path::new(&manifest), &mut words);
    }
    let why = crate::toolchain::become_it(Command::new(&compiler).args(words));
    eprintln!(
        "fastgate: could not start {}: {why}",
        compiler.to_string_lossy()
    );
    Some(ExitCode::from(127))
}

fn argument<'a>(words: &'a [OsString], key: &str) -> Option<&'a OsStr> {
    words
        .windows(2)
        .find(|pair| pair[0] == key)
        .map(|pair| pair[1].as_os_str())
}

fn redirect(dir: &Path, manifest: &Path, words: &mut [OsString]) -> Option<()> {
    let index = words
        .windows(2)
        .position(|p| p[0] == "-C" && p[1].as_encoded_bytes().starts_with(b"incremental="))?
        + 1;
    let src = Path::new(words[index].to_str()?.strip_prefix("incremental=")?);
    let workspace = src.ancestors().nth(3)?;
    if !src.ends_with("target/debug/incremental")
        || !manifest.starts_with(workspace)
        || !Path::new(argument(words, "--out-dir")?).starts_with(src.parent()?)
        || dir.file_name()?.to_str()? != namespace_key(workspace, src)
        || !directory(dir, true)
        || !directory(src, false)
    {
        return None;
    }
    let name = argument(words, "--crate-name")?.to_str()?;
    let path = seed::folder(dir, src, name).ok()?;
    words[index] = format!("incremental={}", path.to_str()?).into();
    Some(())
}
