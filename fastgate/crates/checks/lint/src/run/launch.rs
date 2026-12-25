//! Observe executable resolution for the fresh version probe and for each native invocation.

mod executable;

use super::{Bound, Ctx, Watch, invoke};
use crate::inputs::receipt::{FileReceipt, failed_at};
use crate::inputs::{Roots, config_pins::ConfigPins};
use crate::language::{self, Toolchain};
use crate::tools::{self, js::packages};
use fastgate_base::{executable::which, search_path};
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_exec::process::owned::WorkPhase;
use fastgate_workspace::check::Unit;
#[cfg(unix)]
use rustix::fs::{Access, AtFlags, CWD, accessat};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

pub(super) struct Inputs {
    entries: Entries,
    receipt: FileReceipt,
    /// The shell's own search path, for a launch with a program in a folder fastgate never opens.
    search: Option<OsString>,
}

/// A program that a launch starts from a folder fastgate never opens. It runs as it does in the
/// person's shell, but nothing can tell one copy of it from the next, so no pass may rest on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unseen {
    pub folder: PathBuf,
    /// `None` when `PATH` names such folders alone, so any program may come from one.
    pub program: Option<String>,
}

impl Unseen {
    /// `file`, which leads to `physical`, when either path holds a name fastgate never opens.
    fn of(file: &Path, physical: &Path) -> Option<Self> {
        let closed = [file, physical]
            .into_iter()
            .find(|path| fastgate_base::forbidden(path))?;
        let name = file.file_name()?.to_string_lossy();
        Some(Self {
            folder: closed.parent().unwrap_or(closed).to_owned(),
            program: Some(name.into_owned()),
        })
    }
}

impl Inputs {
    pub(super) fn take(
        unit: &Unit,
        ctx: &Ctx<'_>,
        toolchain: Option<&dyn Toolchain>,
    ) -> invoke::Result<Self> {
        let entries = Entries::resolve(unit, ctx.root, toolchain).map_err(|why| {
            let why = told(
                &why,
                "the configured tool or launcher could not be resolved",
            );
            invoke::error(&code::TOOL_MISSING, format!("{}: {why}", unit.name))
        })?;
        let bind = || -> io::Result<(FileReceipt, Option<OsString>)> {
            let cwd = unit.cwd(ctx.root);
            // Library callers without a foreground scanner retain their package file receipts.
            let standalone = ctx.control.receipts.is_none();
            let collect = |pin: Option<&dyn Toolchain>| {
                InputPaths::collect(&entries, unit, &cwd, ctx.root, standalone, pin)
            };
            let paths = collect(toolchain)?;
            let receipt = FileReceipt::take_paths(
                paths.files.iter().map(String::as_str),
                paths.dirs.iter().map(String::as_str),
                paths.missing.iter().map(String::as_str),
            )?;
            // A pin changed while the receipt was being taken must invalidate the launch.
            let current = language::toolchain(unit, ctx.root).map_err(|_| invalid())?;
            if paths != collect(current.as_deref())? {
                return Err(invalid());
            }
            receipt.verify()?;
            if let Some(sink) = ctx.control.receipts {
                sink.observe_roots(paths.roots(unit, &entries, ctx.root, &cwd)?)?;
            }
            let search = paths.unseen.and_then(|_| std::env::var_os("PATH"));
            Ok((receipt, search))
        };
        let (receipt, search) = bind().map_err(|why| {
            let why = told(&why, "the native launch inputs could not be verified");
            invoke::unreadable(unit, &why)
        })?;
        Ok(Self {
            entries,
            receipt,
            search,
        })
    }

    pub(super) fn bound(&self) -> Bound<'_> {
        Bound {
            launcher: self.entries.launcher.as_deref(),
            tool: &self.entries.tool,
            search: self.search.as_deref(),
        }
    }

    fn verify(&self, unit: &Unit, ctx: &Ctx<'_>) -> invoke::Result<()> {
        let current = language::toolchain(unit, ctx.root).map_err(|_| changed(unit, None))?;
        let entries = Entries::resolve(unit, ctx.root, current.as_deref())
            .map_err(|_| changed(unit, None))?;
        if self.entries != entries {
            return Err(changed(unit, None));
        }
        let verified = self.receipt.verify();
        verified.map_err(|why| changed(unit, failed_at(&why)))
    }

    /// What decides the answer of `command` started from this launch: its program, words, folder
    /// and the variables it sets or removes, the programs the launch resolved to, and the identity
    /// of every file the launch reads.
    pub(super) fn probe_key(&self, command: &Command) -> [u8; 32] {
        let mut hash = Sha256::new();
        let mut put = |bytes: &[u8]| {
            hash.update(bytes.len().to_le_bytes());
            hash.update(bytes);
        };
        put(command.get_program().as_encoded_bytes());
        let args: Vec<_> = command.get_args().collect();
        put(&args.len().to_le_bytes());
        args.iter().for_each(|arg| put(arg.as_encoded_bytes()));
        put(command
            .get_current_dir()
            .map_or(&[][..], |cwd| cwd.as_os_str().as_encoded_bytes()));
        let mut envs: Vec<_> = command.get_envs().collect();
        envs.sort_unstable();
        put(&envs.len().to_le_bytes());
        for (name, value) in envs {
            put(name.as_encoded_bytes());
            match value {
                Some(value) => {
                    put(b"set");
                    put(value.as_encoded_bytes());
                }
                None => put(b"removed"),
            }
        }
        for entry in [self.entries.launcher.as_deref(), Some(&self.entries.tool)] {
            put(entry.map_or(&[][..], |entry| entry.as_os_str().as_encoded_bytes()));
        }
        put(&self.receipt.digest());
        hash.finalize().into()
    }

    pub(super) fn finish(self, unit: &Unit, ctx: &Ctx<'_>) -> invoke::Result<()> {
        self.verify(unit, ctx)?;
        if let Some(sink) = ctx.control.receipts {
            sink.add(self.receipt).map_err(|_| changed(unit, None))?;
        }
        Ok(())
    }
}

pub(super) fn guard<'a>(
    inputs: &'a Inputs,
    unit: &'a Unit,
    ctx: &'a Ctx<'a>,
    watch: &'a Watch,
) -> impl Fn(
    WorkPhase,
    Option<Instant>,
    &mut dyn FnMut() -> fastgate_diag::Result<()>,
) -> fastgate_diag::Result<()>
+ Sync
+ 'a {
    move |phase, deadline, allow| {
        let handoff = matches!(phase, WorkPhase::Handoff);
        if handoff {
            inputs.verify(unit, ctx)?;
        }
        let pinned = tools::pinned_configs(unit.tool).filter(|_| handoff);
        let configs = if let Some(config_changed) = pinned {
            let limit = deadline.ok_or_else(|| config_changed(unit))?;
            let pins = ConfigPins::take(ctx.root, &watch.configs, &watch.before, limit)
                .map_err(|_| config_changed(unit))?;
            Some((pins, limit, config_changed))
        } else {
            None
        };
        let mut gate = |pinned: &mut dyn FnMut() -> io::Result<()>| {
            let mut authorized = || {
                if let Some((_, _, config_changed)) = &configs {
                    pinned().map_err(|_| config_changed(unit))?;
                }
                allow()
            };
            if let Some(check) = ctx.control.before_child {
                check(phase, deadline, &mut authorized)
            } else {
                authorized()
            }
        };
        match &configs {
            Some((pins, limit, config_changed)) => {
                pins.within_gate(*limit, gate, || config_changed(unit))
            }
            None => gate(&mut || Ok(())),
        }
    }
}

/// `path` is the input that changed, when one is known.
fn changed(unit: &Unit, path: Option<&Path>) -> Box<Diagnostic> {
    let path = path.map(|path| format!(": {}", path.display()));
    invoke::error(
        &code::INPUT_CHANGED,
        format!(
            "{}: a native executable, launcher or package input changed{}",
            unit.name,
            path.unwrap_or_default()
        ),
    )
}

/// The files and folders a tool's launch reads, and the names it looks for and does not find.
#[derive(Default, PartialEq, Eq)]
pub(crate) struct InputPaths {
    pub(crate) files: BTreeSet<String>,
    pub(crate) dirs: BTreeSet<String>,
    pub(crate) missing: BTreeSet<String>,
    /// The first program of the launch that is in none of these, because fastgate never opens it.
    unseen: Option<Unseen>,
}

impl InputPaths {
    fn collect(
        entries: &Entries,
        unit: &Unit,
        cwd: &Path,
        root: &Path,
        standalone: bool,
        toolchain: Option<&dyn Toolchain>,
    ) -> io::Result<Self> {
        let mut paths = Self::default();
        let bun = if let Some(launcher) = &entries.launcher {
            paths.program(launcher, (root, cwd), false)?;
            if standalone && opens(launcher)? {
                packages::inputs(launcher, &mut paths)?;
            }
            launcher.file_name().is_some_and(|name| name == "bun")
        } else {
            false
        };
        let bun_replaces_node = bun && unit.launcher.iter().any(|flag| flag == "--bun");
        paths.program(&entries.tool, (root, cwd), bun_replaces_node)?;
        if standalone && opens(&entries.tool)? {
            packages::inputs(&entries.tool, &mut paths)?;
        }
        if bun {
            let tool = unit.executable.as_deref().unwrap_or(unit.tool.executable());
            packages::bun_inputs(cwd, root, tool, &mut paths)?;
        }
        if let Some(toolchain) = toolchain {
            for file in toolchain.files(unit.tool) {
                paths
                    .files
                    .insert(file.to_str().ok_or_else(invalid)?.to_owned());
            }
        }
        packages::lockfiles(cwd, root, &mut paths)?;
        if paths.unseen.is_none() && search_path::own(root).is_err() {
            let search = std::env::var_os("PATH").unwrap_or_default();
            let folder = search_path::hidden(root, &search).into_iter().next();
            paths.unseen = folder.map(|folder| Unseen {
                folder,
                program: None,
            });
        }
        Ok(paths)
    }

    fn roots(&self, unit: &Unit, entries: &Entries, root: &Path, cwd: &Path) -> io::Result<Roots> {
        let mut roots = Roots::default();
        for entry in entries.launcher.iter().chain([&entries.tool]) {
            let physical = fastgate_base::path::canonical(entry)?;
            if Unseen::of(entry, &physical).is_some() {
                continue;
            }
            packages::roots(&mut roots, root, entry, &physical)?;
            roots.anchor(entry.to_owned());
            roots.anchor(physical);
        }
        for file in &self.files {
            roots.anchor(PathBuf::from(file));
        }
        let tool = opens(&entries.tool)?.then_some(entries.tool.as_path());
        tools::launch_roots(unit, &mut roots, &self.files, tool, cwd)?;
        Ok(roots)
    }
}

/// What a unit starts, for the key of its pass.
pub(super) struct Starts {
    /// The launcher first.
    pub(super) programs: Vec<PathBuf>,
    /// The files that their start reads. The packages of a checkout count by what was installed, so
    /// only those elsewhere are listed.
    pub(super) files: BTreeSet<String>,
    pub(super) unseen: Option<Unseen>,
}

pub(super) fn starts(unit: &Unit, root: &Path) -> io::Result<Starts> {
    let toolchain = language::toolchain(unit, root).map_err(|_| invalid())?;
    let pin = toolchain.as_deref();
    let entries = Entries::resolve(unit, root, pin)?;
    let away = !fastgate_base::path::canonical(&entries.tool)?.starts_with(root);
    let paths = InputPaths::collect(&entries, unit, &unit.cwd(root), root, away, pin)?;
    let programs = entries.launcher.into_iter().chain([entries.tool]);
    Ok(Starts {
        programs: programs.collect(),
        files: paths.files,
        unseen: paths.unseen,
    })
}

/// The launcher and the program a launch of `unit` runs, found as the launch finds them.
pub(crate) fn resolved(unit: &Unit, root: &Path) -> io::Result<(Option<PathBuf>, PathBuf)> {
    let toolchain = language::toolchain(unit, root).map_err(|_| invalid())?;
    let entries = Entries::resolve(unit, root, toolchain.as_deref())?;
    Ok((entries.launcher, entries.tool))
}

#[derive(PartialEq, Eq)]
struct Entries {
    launcher: Option<PathBuf>,
    tool: PathBuf,
}

impl Entries {
    fn resolve(unit: &Unit, root: &Path, toolchain: Option<&dyn Toolchain>) -> io::Result<Self> {
        let cwd = unit.cwd(root);
        let launcher = unit
            .launcher
            .first()
            .map(|name| of_the_shell((root, &cwd), name, true))
            .transpose()?;
        let name = unit.executable.as_deref().unwrap_or(unit.tool.executable());
        let installed = if name.contains('/') {
            None
        } else {
            let wrapper = unit
                .launcher
                .first()
                .and_then(|name| Path::new(name).file_name());
            let directory = wrapper
                .and_then(|name| name.to_str())
                .and_then(tools::installed_dir);
            directory.and_then(|dir| {
                cwd.ancestors()
                    .take_while(|p| p.starts_with(root))
                    .map(|at| at.join(dir).join(name))
                    .find(|p| p.is_file())
            })
        };
        let pinned = toolchain
            .filter(|_| unit.executable.is_none())
            .map(|toolchain| toolchain.program(unit.tool));
        let tool = match pinned.or(installed) {
            Some(path) => path,
            None => of_the_shell((root, &cwd), name, launcher.is_none())?,
        };
        Ok(Self { launcher, tool })
    }
}

/// The refusal of a program because of a private folder on `PATH`, in words for a person.
#[derive(Debug)]
struct Hidden(String);

impl std::fmt::Display for Hidden {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Hidden {}

/// The words of [`Hidden`] when `why` is one, else `otherwise`.
pub(crate) fn told(why: &io::Error, otherwise: &str) -> String {
    let hidden = why.get_ref().is_some_and(|inner| inner.is::<Hidden>());
    if hidden {
        why.to_string()
    } else {
        otherwise.into()
    }
}

/// As [`program`], but one that a private folder puts first is the one the person's shell starts.
fn of_the_shell(at: (&Path, &Path), name: &str, executable: bool) -> io::Result<PathBuf> {
    let search = std::env::var_os("PATH").unwrap_or_default();
    match search_path::hidden_program(at.0, at.1, &search, name) {
        Some(folder) => which(at.1, folder.as_os_str(), name).ok_or_else(invalid),
        None => program(at, name, executable),
    }
}

/// The program `name` starts from `cwd` in the project at `root`, on the search path its tools get.
/// A program that this path leaves out is refused, because a later one of its name is another.
pub(crate) fn program(
    (root, cwd): (&Path, &Path),
    name: &str,
    executable: bool,
) -> io::Result<PathBuf> {
    if name.contains('/') || (cfg!(windows) && name.contains('\\')) {
        return candidate(above(root, cwd.join(name))?, executable).ok_or_else(invalid);
    }
    let own = std::env::var_os("PATH").ok_or_else(invalid)?;
    if let Some(folder) = search_path::hidden_program(root, cwd, &own, name) {
        return Err(io::Error::other(Hidden(search_path::refusal(
            &folder, name,
        ))));
    }
    let search = search_path::own(root).map_err(|why| io::Error::other(Hidden(why.into())))?;
    which(cwd, &search.ok_or_else(invalid)?, name).ok_or_else(invalid)
}

/// `path` with no `..` in it, for a program that a folder above the tool's own holds, as the
/// packages of a workspace do. It stays in the project, and names the file that the system starts.
fn above(root: &Path, path: PathBuf) -> io::Result<PathBuf> {
    let climbs = |part| part == std::path::Component::ParentDir;
    if !path.components().any(climbs) {
        return Ok(path);
    }
    let plain = fastgate_base::path::lexical(&path);
    let same = plain.starts_with(root)
        && fastgate_base::path::canonical(&plain)? == fastgate_base::path::canonical(&path)?;
    same.then_some(plain).ok_or_else(invalid)
}

#[cfg(unix)]
fn candidate(path: PathBuf, executable: bool) -> Option<PathBuf> {
    (path.is_file()
        && (!executable || accessat(CWD, &path, Access::EXEC_OK, AtFlags::EACCESS).is_ok()))
    .then_some(path)
}

#[cfg(windows)]
fn candidate(path: PathBuf, executable: bool) -> Option<PathBuf> {
    if path.is_file()
        && (!executable
            || path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
    {
        return Some(path);
    }
    if executable && path.extension().is_none() {
        let path = path.with_extension(std::env::consts::EXE_EXTENSION);
        return path.is_file().then_some(path);
    }
    None
}

/// Whether fastgate may open the program at `path`.
fn opens(path: &Path) -> io::Result<bool> {
    let physical = fastgate_base::path::canonical(path)?;
    Ok(Unseen::of(path, &physical).is_none())
}

impl InputPaths {
    /// Adds the program at `path` and what starts it, up to one that fastgate never opens.
    fn program(
        &mut self,
        path: &Path,
        (root, cwd): (&Path, &Path),
        bun_replaces_node: bool,
    ) -> io::Result<()> {
        let mut pending = vec![path.to_owned()];
        while let Some(path) = pending.pop() {
            let name = utf8(&path)?;
            if self.files.contains(&name) {
                continue;
            }
            let physical = fastgate_base::path::canonical(&path)?;
            if let Some(unseen) = Unseen::of(&path, &physical) {
                self.unseen.get_or_insert(unseen);
                continue;
            }
            self.files.insert(name);
            let file = fastgate_base::fs::regular::open(&physical)
                .map_err(|_| invalid())?
                .ok_or_else(invalid)?;
            let mut head = Vec::new();
            file.take(256).read_to_end(&mut head)?;
            if head.starts_with(b"\x7fELF") || head.starts_with(b"#!") {
                let interpreter = executable::interpreter(&physical).map_err(|_| invalid())?;
                if let Some(interpreter) = interpreter {
                    if interpreter == Path::new("/usr/bin/env") {
                        let name = env_program(&head)?;
                        if !bun_replaces_node || name != "node" {
                            pending.push(of_the_shell((root, cwd), name, true)?);
                        }
                    }
                    pending.push(interpreter);
                }
            }
            if self.files.len() > 20_000 {
                return Err(invalid());
            }
        }
        Ok(())
    }
}

fn env_program(head: &[u8]) -> io::Result<&str> {
    let line = head
        .split(|byte| *byte == b'\n')
        .next()
        .ok_or_else(invalid)?;
    let text = std::str::from_utf8(line.strip_prefix(b"#!").ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    let mut args = text.split_ascii_whitespace().skip(1);
    let first = args.next().ok_or_else(invalid)?;
    let name = if first == "-S" {
        args.next().ok_or_else(invalid)?
    } else {
        first
    };
    if name.starts_with('-') || name.contains('=') {
        return Err(invalid());
    }
    Ok(name)
}

pub(crate) fn utf8(path: &Path) -> io::Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(invalid)
}

pub(crate) fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "an unverified native launch input",
    )
}
