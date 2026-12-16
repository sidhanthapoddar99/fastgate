//! The programs a build rests on: CMake, CTest and the compilers, with what tells one version of
//! them from another.

use super::{Builder, OLDEST, Stop};
use crate::changes::{Stamp, now};
use crate::folder::Record;
use crate::project::{found, start};
use crate::sharing;
use fastgate_diag::codes::run as code;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

impl Builder<'_> {
    /// The program `cmake` and its version. One that is the same file as before is not asked again,
    /// unless it only starts another program, which can change behind it.
    pub(super) fn version(&self, record: &Record) -> Result<(String, String), Stop> {
        let cwd = start(self.ctx.run, self.ctx.root);
        let program = found(&["cmake"], cwd, &|name| self.env.get(name).cloned());
        let real = program.and_then(|path| fastgate_base::path::canonical(&path).ok());
        let itself = real.filter(|path| {
            self.ctx.run.wrap.is_empty() && path.file_stem().is_some_and(|name| name == "cmake")
        });
        let file = itself.map(|path| described(&path)).unwrap_or_default();
        if !file.is_empty() && record.cmake.0 == file {
            return Ok(record.cmake.clone());
        }
        let said = self.ask(&["cmake".to_owned(), "--version".to_owned()])?;
        let version = said
            .lines()
            .find_map(|line| line.strip_prefix("cmake version "));
        let version = version.unwrap_or_default().trim().to_owned();
        let mut parts = version.split('.').map(|part| part.parse().unwrap_or(0));
        if (parts.next().unwrap_or(0), parts.next().unwrap_or(0)) < OLDEST {
            let (major, minor) = OLDEST;
            return Err(self.fault(format!(
                "it needs CMake {major}.{minor} or newer, and `cmake --version` says `{}`",
                said.lines().next().unwrap_or_default()
            )));
        }
        Ok((file, version))
    }

    /// The program behind `name`, as the cache's entry `key` says, because a version manager's
    /// stand-in for it looks up the version again on each call.
    pub(super) fn program(
        &self,
        entries: &BTreeMap<String, String>,
        key: &str,
        name: &str,
    ) -> String {
        let real = entries.get(key).filter(|path| {
            self.ctx.run.wrap.is_empty()
                && Path::new(path).is_absolute()
                && Path::new(path).is_file()
        });
        real.map_or(name, String::as_str).to_owned()
    }

    /// What the folder's configure call rests on beside the project's own files. Settings files
    /// that cannot all be named give an answer no other run gives, so the folder is made again.
    pub(super) fn made_with(&self, record: &Record) -> Result<Vec<String>, Stop> {
        let mut with = vec![record.cmake.1.clone()];
        let env = |name: &str| self.env.get(name).cloned();
        match self.project.settings_files(self.ctx.root, &env) {
            Ok(files) => with.extend(files.iter().map(|file| described(file))),
            Err(why) => {
                self.ctx
                    .launcher
                    .note(&format!("configures from nothing: {why}"));
                with.push(format!("{:?}", now()));
            }
        }
        if self.sharing.is_some() {
            with.push(sharing::identity());
        }
        with.extend(self.compilers_are(record)?);
        Ok(with)
    }

    /// What tells the compilers of the last configure call from any others.
    pub(super) fn compilers_are(&self, record: &Record) -> Result<Vec<String>, Stop> {
        let mut with = Vec::new();
        for compiler in &record.compilers {
            if !compiler.is_file() {
                with.push(format!("{} is gone", compiler.display()));
                continue;
            }
            with.push(described(compiler));
            if !is_itself(compiler) {
                let program = compiler.display().to_string();
                with.push(self.ask(&[program, "--version".to_owned()])?);
            }
        }
        Ok(with)
    }

    /// Each compiler of the last configure call, by its path, and what tells it from every other:
    /// its own bytes, the bytes of each program it says it runs, and its version.
    pub(super) fn identities(
        &self,
        record: &Record,
        store: &Path,
    ) -> Result<Vec<sharing::Compiler>, Stop> {
        // Shared compiles are off where `PATH` has a relative entry, so the folder here is moot.
        let cwd = start(self.ctx.run, self.ctx.root);
        let search = |name: &str| found(&[name], cwd, &|var| self.env.get(var).cloned());
        let mut all = Vec::new();
        for compiler in &record.compilers {
            let program = compiler.display().to_string();
            let mut said = vec![self.ask(&[program.clone(), "--version".to_owned()])?];
            // GCC runs the LTO programs in a link of objects compiled for it, even without `-flto`.
            let named = [
                "cc1",
                "cc1plus",
                "as",
                "collect2",
                "ld",
                "lto1",
                "lto-wrapper",
            ];
            for name in named.into_iter().chain(["liblto_plugin.so"]) {
                let asked = [program.clone(), format!("-print-prog-name={name}")];
                said.push(self.ask(&asked)?);
            }
            let identity = sharing::compiler_identity(store, compiler, &said, &search);
            let identity = identity.map_err(|why| self.fault(why))?;
            let linker = self.linker(compiler, &identity, store, &search);
            all.push(sharing::Compiler {
                program,
                identity,
                linker,
            });
        }
        Ok(all)
    }

    /// What tells the linker that `compiler` runs from every other: the compiler's identity, the
    /// linker's version and the bytes of the programs of its name. `None` when the driver names
    /// no linker of a kind fastgate knows, or none of its programs is found, so links run alone.
    fn linker(
        &self,
        compiler: &Path,
        identity: &str,
        store: &Path,
        search: &dyn Fn(&str) -> Option<std::path::PathBuf>,
    ) -> Option<String> {
        let program = compiler.display().to_string();
        let said = self
            .ask(&[program.clone(), "-Wl,--version".to_owned()])
            .ok()?;
        let said = sharing::linker_said(&said)?;
        let mut programs: Vec<String> = said.ran.into_iter().collect();
        for name in said.names {
            let asked = [program.clone(), format!("-print-prog-name={name}")];
            programs.push(self.ask(&asked).ok()?.trim().to_owned());
        }
        let found = |name: &String| match Path::new(name).is_absolute() {
            true => Path::new(name).is_file(),
            false => search(name).is_some(),
        };
        programs.iter().any(found).then_some(())?;
        let mut parts = vec![identity.to_owned(), said.version];
        parts.extend(programs);
        sharing::compiler_identity(store, compiler, &parts, search).ok()
    }

    /// What `argv` printed on stdout, one line each. It must succeed. A question that a plain child
    /// cannot answer is asked under the target's guard, whose error keeps what the program said.
    pub(super) fn ask(&self, argv: &[String]) -> Result<String, Stop> {
        let launcher = self.ctx.launcher;
        if let Some(printed) = launcher.ask_plainly(argv, self.ctx.run.timeout) {
            return Ok(printed.lines().map(|line| format!("{line}\n")).collect());
        }
        let mut said = String::new();
        self.lines(argv, &mut |line| {
            said.push_str(line);
            said.push('\n');
        })?;
        Ok(said)
    }

    pub(super) fn lines(
        &self,
        argv: &[String],
        give: &mut dyn FnMut(&str),
    ) -> fastgate_diag::Result<()> {
        let launcher = self.ctx.launcher;
        let mut first = String::new();
        let ended = launcher.run(argv, &[], self.ctx.target_cap(), &mut |line| {
            give(line);
            if first.is_empty() {
                first = line.trim().to_owned();
            }
            false
        })?;
        if ended.exit == Some(0) {
            return Ok(());
        }
        let mut why = format!("`{}` failed", argv.join(" "));
        if !first.is_empty() {
            why = format!("{why}: {}", launcher.redact(&first));
        }
        Err(self.diagnostic(&code::CANNOT_START, why).boxed())
    }
}

/// The file behind `path`, every link followed, and what tells it from another one at that place.
fn described(path: &Path) -> String {
    let real = fastgate_base::path::canonical(path).unwrap_or_else(|_| path.to_owned());
    format!("{} {:?}", real.display(), Stamp::of(&real))
}

/// Whether the file behind `path` is a compiler. A script or another program in its place can pick
/// another compiler and stay the same file.
fn is_itself(path: &Path) -> bool {
    let Ok(real) = fastgate_base::path::canonical(path) else {
        return false;
    };
    let name = real.file_name().unwrap_or_default().to_string_lossy();
    let named = ["gcc", "g++", "clang", "cl.exe"];
    let mut start = [0; 2];
    let read = File::open(&real).and_then(|mut file| file.read_exact(&mut start));
    read.is_ok() && start != *b"#!" && named.iter().any(|part| name.contains(part))
}

/// The entries of the cache the last configure call left in `dir`.
pub(super) fn cache(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let path = dir.join("CMakeCache.txt");
    let bytes = std::fs::read(&path).map_err(|why| format!("{}: {why}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let entry = |line: &str| {
        let (name, rest) = line.split_once(':')?;
        Some((
            name.to_owned(),
            rest.split_once('=')?.1.trim_end().to_owned(),
        ))
    };
    let lines = text.lines().filter(|line| !line.starts_with(['#', '/']));
    Ok(lines.filter_map(entry).collect())
}

/// The compiler of each language the project uses.
pub(super) fn compilers(entries: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let compiler = |(name, value): (&String, &String)| {
        let language = name.strip_prefix("CMAKE_")?.strip_suffix("_COMPILER")?;
        (!language.contains('_') && Path::new(value).is_file()).then(|| PathBuf::from(value))
    };
    entries.iter().filter_map(compiler).collect()
}

#[cfg(test)]
mod tests;
