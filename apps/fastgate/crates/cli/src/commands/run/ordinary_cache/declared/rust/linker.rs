//! Resolve the programs and search directories behind an explicit Cargo linker.

mod settings;
mod shell;

pub(super) use settings::Settings;

use super::refusal;
use fastgate_cache::Unkeyable;
use fastgate_observe::{
    InputKind, executable_interpreter_file, forbidden,
    ordinary::{InputStamp, recheck_input},
    probe,
};
use rustix::fs::{Access, AtFlags, CWD, Mode, OFlags, ResolveFlags, accessat, openat2};
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Instant,
};

const MAX_DEPTH: usize = 8;
const MAX_INPUTS: usize = 1024;
const MAX_SCRIPT: u64 = 32 * 1024;

#[derive(Clone, Copy)]
enum Dependency<'a> {
    Program(&'a str),
    Search(&'a str),
}

struct Inventory<'a> {
    root: &'a Path,
    searches: [&'a [PathBuf]; 2],
    prior: &'a [InputStamp],
    until: Instant,
    stamps: BTreeMap<(PathBuf, InputKind), InputStamp>,
}

impl Inventory<'_> {
    fn program(&mut self, path: &Path, depth: usize) -> Result<(), Unkeyable> {
        self.check_budget(depth)?;
        let binding = Binding::read(path)?;
        if !binding.meta.is_file() || !can_execute(&binding.real) {
            return Err(refusal("the configured Cargo linker is not executable"));
        }
        if binding
            .real
            .file_name()
            .is_some_and(|name| name == "mise" || name == "rustup")
        {
            return Err(refusal("a Cargo linker resolves to a toolchain launcher"));
        }
        let mut file = binding.open()?;
        self.inspect(&mut file, depth)?;
        self.record(binding, InputKind::NativeContent)
    }

    fn inspect(&mut self, file: &mut File, depth: usize) -> Result<(), Unkeyable> {
        let mut magic = [0; 4];
        file.read_exact(&mut magic).map_err(|_| unreadable())?;
        file.seek(SeekFrom::Start(0)).map_err(|_| unreadable())?;
        if &magic == b"\x7fELF" {
            if let Some(path) = executable_interpreter_file(file).map_err(|_| {
                refusal("the configured Cargo linker has an unreadable ELF interpreter")
            })? {
                self.program(&path, depth + 1)?;
            }
            return Ok(());
        }
        let mut script = String::new();
        file.take(MAX_SCRIPT + 1)
            .read_to_string(&mut script)
            .map_err(|_| unreadable())?;
        if script.len() as u64 > MAX_SCRIPT {
            return Err(unreadable());
        }
        for dependency in shell::dependencies(&script)? {
            self.dependency(dependency, depth + 1)?;
        }
        Ok(())
    }

    fn dependency(&mut self, dependency: Dependency<'_>, depth: usize) -> Result<(), Unkeyable> {
        match dependency {
            Dependency::Program(name) => self.named_program(name, depth),
            Dependency::Search(path) => self.directory(Path::new(path), depth),
        }
    }

    fn named_program(&mut self, name: &str, depth: usize) -> Result<(), Unkeyable> {
        let [normal, self_contained] = self.searches;
        let first = resolve(name, normal)?;
        let second = resolve(name, self_contained)?;
        self.program(&first, depth)?;
        if first != second {
            self.program(&second, depth)?;
        }
        Ok(())
    }

    fn directory(&mut self, path: &Path, depth: usize) -> Result<(), Unkeyable> {
        self.check_budget(depth)?;
        let binding = Binding::read(path)?;
        if !binding.meta.is_dir() {
            return Err(unreadable());
        }
        for entry in fs::read_dir(path).map_err(|_| unreadable())? {
            self.check_budget(depth)?;
            let binding = Binding::read(&entry.map_err(|_| unreadable())?.path())?;
            self.entry(binding, depth + 1)?;
        }
        self.record(binding, InputKind::DirectoryListing)
    }

    fn entry(&mut self, binding: Binding, depth: usize) -> Result<(), Unkeyable> {
        if binding.meta.is_dir() && binding.requested == binding.real {
            self.directory(&binding.requested, depth)
        } else if binding.meta.is_file() && binding.meta.mode() & 0o111 != 0 {
            self.program(&binding.requested, depth)
        } else if binding.meta.is_file() {
            self.record(binding, InputKind::NativeContent)
        } else {
            Err(unreadable())
        }
    }

    fn record(&mut self, binding: Binding, kind: InputKind) -> Result<(), Unkeyable> {
        let path = &binding.requested;
        let key = (
            path.strip_prefix(self.root).unwrap_or(path).to_owned(),
            kind,
        );
        let prior = self.prior.iter().find(|item| item.key() == (&key.0, kind));
        let stamp = recheck_input(self.root, path.clone(), kind, prior)
            .map_err(|_| refusal("a configured Cargo linker input could not be fingerprinted"))?
            .relative_to(self.root);
        binding.verify()?;
        if let Some(previous) = self.stamps.insert(key, stamp.clone())
            && previous != stamp
        {
            return Err(unreadable());
        }
        Ok(())
    }

    fn check_budget(&self, depth: usize) -> Result<(), Unkeyable> {
        if depth > MAX_DEPTH
            || self.stamps.len() >= MAX_INPUTS
            || probe::remaining(self.until).is_err()
        {
            return Err(refusal(
                "the Cargo linker input inventory exceeded its limit",
            ));
        }
        Ok(())
    }
}

fn resolve(name: &str, search: &[PathBuf]) -> Result<PathBuf, Unkeyable> {
    let path = Path::new(name);
    if path.is_absolute() {
        return Ok(path.to_owned());
    }
    if name.is_empty() || name.contains('/') {
        return Err(unreadable());
    }
    for directory in search {
        let path = directory.join(name);
        if !directory.is_absolute() || forbidden(&path) {
            return Err(unreadable());
        }
        match fs::metadata(&path) {
            Ok(meta) if meta.is_file() && can_execute(&path) => return Ok(path),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(unreadable()),
        }
    }
    Err(refusal(
        "a Cargo linker program could not be resolved on the target PATH",
    ))
}

fn can_execute(path: &Path) -> bool {
    accessat(CWD, path, Access::EXEC_OK, AtFlags::EACCESS).is_ok()
}

#[derive(Clone)]
pub(super) struct Binding {
    requested: PathBuf,
    real: PathBuf,
    meta: Metadata,
}

impl Binding {
    fn read(path: &Path) -> Result<Self, Unkeyable> {
        Self::optional(path)?.ok_or_else(unreadable)
    }

    pub(super) fn optional(path: &Path) -> Result<Option<Self>, Unkeyable> {
        if !path.is_absolute() || forbidden(path) {
            return Err(unreadable());
        }
        let real = match path.canonicalize() {
            Ok(real) => real,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(unreadable()),
        };
        if forbidden(&real) {
            return Err(unreadable());
        }
        let fd = openat2(
            CWD,
            path,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_MAGICLINKS,
        )
        .map_err(|_| unreadable())?;
        let meta = File::from(fd).metadata().map_err(|_| unreadable())?;
        if !fs::metadata(&real).is_ok_and(|current| revision(&current) == revision(&meta)) {
            return Err(unreadable());
        }
        Ok(Some(Self {
            requested: path.to_owned(),
            real,
            meta,
        }))
    }

    pub(super) fn open(&self) -> Result<File, Unkeyable> {
        if !self.meta.is_file() {
            return Err(unreadable());
        }
        let fd = openat2(
            CWD,
            &self.real,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )
        .map_err(|_| refusal("a configured Cargo linker input could not be opened"))?;
        let file = File::from(fd);
        if !file
            .metadata()
            .is_ok_and(|meta| revision(&meta) == revision(&self.meta))
        {
            return Err(unreadable());
        }
        Ok(file)
    }

    pub(super) fn verify(&self) -> Result<(), Unkeyable> {
        let current = Self::read(&self.requested)?;
        if current.real != self.real || revision(&current.meta) != revision(&self.meta) {
            return Err(unreadable());
        }
        Ok(())
    }
}

type Revision = (u64, u64, u64, u32, (i64, i64), (i64, i64));

fn revision(meta: &Metadata) -> Revision {
    (
        meta.dev(),
        meta.ino(),
        meta.size(),
        meta.mode(),
        (meta.mtime(), meta.mtime_nsec()),
        (meta.ctime(), meta.ctime_nsec()),
    )
}

fn unreadable() -> Unkeyable {
    refusal("a configured Cargo linker input could not be resolved or read")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn path_search_uses_the_first_linker_executable_by_this_user() {
        if rustix::process::geteuid().is_root() {
            return;
        }
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let candidate = first.path().join("linker");
        let expected = second.path().join("linker");
        for (path, mode) in [(&candidate, 0o411), (&expected, 0o755)] {
            fs::write(path, "").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
        let search = [first.path().to_owned(), second.path().to_owned()];
        assert_eq!(resolve("linker", &search).unwrap(), expected);
    }
}
