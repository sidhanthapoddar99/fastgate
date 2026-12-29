//! Keep Cargo's normal disk tree. A compiler started under Cargo's build lock can use a
//! private folder for its next incremental session. A lost cache needs no repair in
//! the checkout, and a plain Cargo invocation still sees the last disk sessions.

mod compiler;
#[cfg(test)]
mod nested;
pub(crate) mod outputs;
mod save;
mod seed;
mod spill;
pub(crate) mod unit;

use super::{Config, Entry, cargo_config, free_choice, lane, namespace, namespace_key, rust_build};
use fastgate_base::fs::{atomic, memory};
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
        match free_choice(root, run).and_then(|choice| source(choice, run, lane)) {
            Ok(pair) => {
                seeds.insert(pair);
            }
            Err(why) => last = why,
        }
    }
    // All builds of a lane are of one workspace.
    let (workspace, folder) = seeds.first().ok_or(last)?;
    let own = lane.map(|lane| lane::seeds::Seeds::of(lane, workspace, folder));
    let own = own.transpose()?;
    Ok(Seeds {
        sources: seeds,
        own,
    })
}

impl Seeds {
    pub fn start(self, mut cache: Cache) -> Result<Cache, String> {
        let result = self
            .record(cache.directory())
            .and_then(|()| cache.packages(save::stage, outputs::pack));
        if let Err(reason) = result {
            cache.decline().map_err(|e| e.to_string())?;
            return Err(reason.to_string());
        }
        Ok(cache)
    }

    fn record(self, root: &Path) -> io::Result<()> {
        if let Some(own) = self.own {
            let record = serde_json::to_vec(&own)?;
            for (workspace, src) in self.sources {
                let dir = root.join(namespace_key(&workspace, &src));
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

fn source(
    (config, workspace): (Config, PathBuf),
    run: &Run,
    lane: Option<&Lane>,
) -> Result<(PathBuf, PathBuf), String> {
    if rust_build(run).is_some_and(|build| build.profile.is_some()) || custom(&config, run) {
        return Err("Cargo has a custom profile or compiler".into());
    }
    let build = lane.map_or_else(
        || workspace.join("target"),
        |lane| lane::build_dir(&lane.dir),
    );
    let src = build.join("debug/incremental");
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
    choice: (Config, PathBuf),
    run: &Run,
    cache: &Path,
    lane: Option<&Lane>,
    entry: Entry,
) -> Result<PathBuf, String> {
    let (workspace, src) = source(choice, run, lane)?;
    let dir = namespace(cache, &workspace, &src, entry)?;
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
    let index = words
        .windows(2)
        .position(|p| p[0] == "-C" && p[1].as_encoded_bytes().starts_with(b"incremental="))?
        + 1;
    let src = Path::new(words[index].to_str()?.strip_prefix("incremental=")?);
    // In a lane Cargo starts the checkout's own workspace wrapper, whose path sets its units apart.
    let own = own(dir);
    let workspace = match &own {
        Some(own) => {
            let wrapper = lane::wrapper_path(src.ancestors().nth(3)?, &own.id);
            (src.ends_with("build/debug/incremental") && compiler == wrapper)
                .then_some(&*own.workspace)?
        }
        None if src.ends_with("target/debug/incremental") => src.ancestors().nth(3)?,
        None => return None,
    };
    if !manifest.starts_with(workspace)
        || !Path::new(argument(words, "--out-dir")?).starts_with(src.parent()?)
        || dir.file_name()?.to_str()? != namespace_key(workspace, src)
        || !directory(dir, true)
        || !directory(src, false)
    {
        return None;
    }
    let output = Path::new(argument(words, "--out-dir")?);
    let name = argument(words, "--crate-name")?.to_str()?;
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let (key, program) = unit::key(dir, name, words)?;
    let ram = dir.join(&key);
    let (notes, artifact) = if reader {
        (None, None)
    } else {
        reserve(dir, src, &key, own.as_ref(), output, program)?
    };
    if notes.is_none() && artifact.is_none() && !ram.is_dir() {
        return None;
    }
    Some(compiler::Session {
        index,
        source: src.to_owned(),
        ram,
        notes,
        output: artifact,
    })
}

fn reserve(
    dir: &Path,
    src: &Path,
    key: &str,
    own: Option<&lane::seeds::Seeds>,
    output: &Path,
    program: bool,
) -> Option<(Option<fs::File>, Option<fs::File>)> {
    let mut artifact = None;

    use fastgate_queue::builds::packages::trial::Outputs;
    let mode = own.map_or(Outputs::Never, |s| s.outputs);
    let place = || outputs::place(dir, src, output, program).ok();
    if mode == Outputs::AsNow {
        artifact = place();
    }
    let notes = seed::folder(dir, src, key, own.map(|own| &own.units))
        .ok()
        .map(|(_, pin)| pin);
    if mode == Outputs::NotesFirst && notes.is_some() {
        artifact = place();
    } else if own.is_some()
        && mode != Outputs::AsNow
        && let Some(unit) = output.parent()
        && unit.is_symlink()
    {
        outputs::restore(unit, true).ok()?;
    }

    Some((notes, artifact))
}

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
                eprintln!("fastgate: RAM shutdown save failed: {why}");
                ExitCode::from(3)
            }
        },
    )
}
