//! Keep Cargo's normal disk tree. A compiler started under Cargo's build lock can use a
//! private folder for its next incremental session. A lost cache needs no repair in
//! the checkout, and a plain Cargo invocation still sees the last disk sessions.

mod compiler;
mod namespace;
pub(crate) mod outputs;
mod save;
mod seed;
mod spill;
#[cfg(test)]
mod tests;
pub(crate) mod unit;

use super::{Choice, Config, Entry, cargo_config, in_checkout, lane, profile_folder, rust_build};
use fastgate_base::fs::{atomic, memory};
use fastgate_base::ram_builds;
use fastgate_queue::builds::Cache;
use fastgate_run::placement::Lane;
use fastgate_workspace::config::Run;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const PROGRAMS: &str = "ram-test-programs";
pub(super) const READER: &str = "fastgate-reader-rustc";
pub(super) const WRAPPER: &str = "fastgate-incremental-rustc";

/// The different disk seeds the run's targets can use.
pub struct Seeds {
    sources: BTreeSet<(PathBuf, PathBuf)>,
    /// In a lane, the folders there that are this checkout's.
    own: Option<lane::seeds::Seeds>,
}

/// The cold build leaves rustc a disk seed. Skip even the queue claim until a seed exists.
pub fn available(root: &Path, runs: &[&Run], lane: Option<&Lane>) -> Result<Seeds, String> {
    let mut last = "this run has no private Cargo build".to_owned();
    let mut seeds = BTreeSet::new();
    for run in runs {
        match in_checkout(root, run).and_then(|choice| source(choice, run, lane)) {
            Ok(pair) => {
                seeds.insert(pair);
            }
            Err(why) => last = why,
        }
    }
    // All builds of a lane are of one workspace.
    let (workspace, _) = seeds.first().ok_or(last)?;
    let own = lane.map(|lane| lane::seeds::Seeds::of(lane, workspace));
    let own = own.transpose()?;
    Ok(Seeds {
        sources: seeds,
        own,
    })
}

impl Seeds {
    pub fn start(self, mut cache: Cache, programs: bool) -> Result<Cache, String> {
        let result = self
            .record(cache.directory(), programs)
            .and_then(|()| cache.packages(save::stage));
        if let Err(reason) = result {
            cache.decline().map_err(|e| e.to_string())?;
            return Err(reason.to_string());
        }
        Ok(cache)
    }

    fn record(self, root: &Path, programs: bool) -> io::Result<()> {
        if self.own.is_none() {
            // One checkout pin covers all compilers until the last test.
            // No user environment variable can grant this permission.
            let permission = root.join(PROGRAMS);
            if programs {
                if !permission.try_exists()? {
                    fs::File::create_new(permission)?;
                }
            } else if permission.try_exists()? {
                fs::remove_file(permission)?;
            }
        }
        if let Some(own) = self.own {
            let record = serde_json::to_vec(&own)?;
            for (workspace, src) in self.sources {
                let dir = root.join(namespace::name(&workspace, &src));
                atomic::write_unflushed(&dir.with_extension("own"), &record)
                    .map_err(|e| io::Error::other(e.cause))?;
            }
        }
        Ok(())
    }
}

fn own(dir: &Path) -> Option<lane::seeds::Seeds> {
    let path = dir.with_extension("own");
    let bytes = fastgate_base::fs::regular::read(&path, 1024 * 1024).ok()??;
    serde_json::from_slice(&bytes).ok()
}

/// The workspace of the run's target and the folder of its incremental files on the disk.
fn source(
    (config, workspace, folder): Choice,
    run: &Run,
    lane: Option<&Lane>,
) -> Result<(PathBuf, PathBuf), String> {
    if custom(&config, run) {
        return Err(ram_builds::OWN_COMPILER.into());
    }
    let build = lane.map_or(folder, |lane| lane::build_dir(&lane.dir));
    let profile = rust_build(run).map_or("debug", profile_folder);
    let src = build.join(profile).join("incremental");
    if !directory(&src, false) || !fs::read_dir(&src).is_ok_and(|mut d| d.next().is_some()) {
        return Err(ram_builds::FIRST_BUILD.into());
    }
    Ok((workspace, src))
}

/// Whether Cargo starts another program than the toolchain's compiler. It takes only one wrapper, the
/// project's or the cache's, and how another compiler names its sessions is not known.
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
    choice: Choice,
    run: &Run,
    cache: &Path,
    lane: Option<&Lane>,
    entry: Entry,
) -> Result<PathBuf, String> {
    let (workspace, src) = source(choice, run, lane)?;
    let dir = namespace::make(cache, &workspace, &src, entry)?;
    if !directory(&dir, true) {
        return Err("the private incremental folder is unavailable".into());
    }
    let exe = fastgate_base::own_program::startable().map_err(|e| e.to_string())?;
    for name in [WRAPPER, READER] {
        let link = dir.join(name);
        if fs::read_link(&link).as_ref().ok() != Some(&exe) {
            install(&dir, &link, &exe)
                .map_err(|e| format!("cannot prepare the compiler wrapper: {e}"))?;
        }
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

/// Cargo invokes the compiler wrapper through a link in this checkout’s cache.
pub fn stand_in_for_rustc() -> Option<ExitCode> {
    let mut argv = std::env::args_os();
    let wrapper = PathBuf::from(argv.next()?);
    let reader = match wrapper.file_name()?.to_str()? {
        WRAPPER => false,
        READER => true,
        _ => return None,
    };
    let compiler = argv.next()?;
    let mut words: Vec<_> = argv.collect();
    let managed = std::env::var_os("CARGO_MANIFEST_DIR").and_then(|manifest| {
        redirect(
            wrapper.parent()?,
            Path::new(&manifest),
            Path::new(&compiler),
            &words,
            reader,
        )
    });
    if let Some(session) = managed {
        return Some(session.run(&compiler, &mut words).unwrap_or_else(|why| {
            eprintln!("fastgate: could not run rustc: {why}");
            ExitCode::from(127)
        }));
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

fn redirect(
    dir: &Path,
    manifest: &Path,
    compiler: &Path,
    words: &[OsString],
    reader: bool,
) -> Option<compiler::Session> {
    let (index, named) = disk_notes(words)?;
    let output = Path::new(argument(words, "--out-dir")?);
    // A project can name its folder by a path that goes through a link.
    let src = &*named.canonicalize().ok()?;
    let own = own(dir);
    if !output.starts_with(named.parent()?)
        || !serves(dir, src, (manifest, compiler), own.as_ref())
        || !directory(dir, true)
        || !directory(src, false)
    {
        return None;
    }
    let (key, program) = unit::key(dir, crate_name(words)?, words)?;
    let ram = dir.join(&key);
    let (notes, artifact) = if reader {
        (None, None)
    } else {
        reserve(dir, src, &key, own.as_ref(), output, program)?
    };
    if notes.is_none() && artifact.is_none() && !ram.is_dir() {
        return None;
    }
    let link =
        if notes.is_some() && own.is_none() && (!program || dir.parent()?.join(PROGRAMS).is_file())
        {
            outputs::checkout::Link::claim(words, &ram, src, output, program)
        } else {
            None
        };
    Some(compiler::Session {
        link,
        index,
        source: src.to_owned(),
        ram,
        notes,
        output: artifact,
    })
}

/// The folder on the disk that these words of a compiler name for its incremental files, and the
/// place of the word.
fn disk_notes(words: &[OsString]) -> Option<(usize, &Path)> {
    let index = words
        .windows(2)
        .position(|p| p[0] == "-C" && p[1].as_encoded_bytes().starts_with(b"incremental="))?
        + 1;
    let folder = words[index].to_str()?.strip_prefix("incremental=")?;
    Some((index, Path::new(folder)))
}

/// The crate that these words of a compiler name, when it can name a folder.
fn crate_name(words: &[OsString]) -> Option<&str> {
    let name = argument(words, "--crate-name")?.to_str()?;
    let whole = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    whole.then_some(name)
}

/// Whether `dir` was prepared for the compiler's disk files `src` and for the workspace that holds
/// the package at `manifest`.
fn serves(
    dir: &Path,
    src: &Path,
    (manifest, compiler): (&Path, &Path),
    own: Option<&lane::seeds::Seeds>,
) -> bool {
    let Some(own) = own else {
        let mut folders = manifest.ancestors();
        return folders.any(|workspace| namespace::is(dir, workspace, src));
    };
    // In a lane Cargo starts the checkout's own workspace wrapper, whose path sets its units apart.
    let mut above = src.ancestors();
    let lane = above.nth(3);
    lane.is_some_and(|lane| lane::wrapper_path(lane, &own.id) == compiler)
        && manifest.starts_with(&own.workspace)
        && namespace::is(dir, &own.workspace, src)
}

fn reserve(
    dir: &Path,
    src: &Path,
    key: &str,
    own: Option<&lane::seeds::Seeds>,
    output: &Path,
    program: bool,
) -> Option<(Option<fs::File>, Option<fs::File>)> {
    use fastgate_queue::builds::packages::policy::Outputs;
    let notes = seed::folder(dir, src, (key, program), own.map(|own| &own.units))
        .ok()
        .map(|(_, pin)| pin);
    let artifact = if notes.is_some() && own.is_some_and(|s| s.outputs == Outputs::NotesFirst) {
        outputs::place(dir, src, output, program).ok()
    } else {
        if own.is_some()
            && let Some(unit) = output.parent()
            && unit.is_symlink()
        {
            outputs::restore(unit, true).ok()?;
        }
        None
    };
    Some((notes, artifact))
}

/// The same publisher serves shutdown and idle reclamation.
pub const SAVE: Option<fastgate_queue::builds::Stage> = Some(save::stage);

/// Only the transient service invokes this alternate program name.
pub fn save_on_exit() -> Option<std::process::ExitCode> {
    use std::process::ExitCode;
    let mut args = std::env::args_os();
    if args.len() != 1 || args.next()? != fastgate_exec::isolation::systemd::cache_save::PROGRAM {
        return None;
    }
    Some(
        match fastgate_queue::builds::packages::shutdown(save::stage) {
            Ok(bytes) => {
                eprintln!("fastgate: saved {bytes} bytes at shutdown");
                ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("fastgate: RAM cache shutdown save failed: {why}");
                ExitCode::from(3)
            }
        },
    )
}
