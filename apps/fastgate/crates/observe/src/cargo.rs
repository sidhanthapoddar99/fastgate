//! The exact Cargo-home files used for locking and the SQLite last-use tracker.

use rustix::fd::AsFd;
use rustix::fs::{CWD, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat2};
use rustix::io::Errno;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};

mod build_locks;
mod cold_mount;
pub(crate) mod compiler_output;
mod diagnostic;
mod fingerprint;
mod home_witness;
mod lifecycle;
mod programs;
mod script;

pub(crate) use build_locks::BuildLocks;
pub(crate) use build_locks::{can_move_directory, can_replace_entry};
use cold_mount::TrustedCargoTarget;
pub use cold_mount::{CargoMountView, CargoTargetIdentity, ColdCargoMount};
pub(crate) use compiler_output::RetiredOutput;
pub use compiler_output::{CargoCompilerOverwrite, CargoOutputReplacement};
pub(crate) use diagnostic::ObservedCall;
pub(crate) use fingerprint::FingerprintKind;
pub use fingerprint::{
    CargoArtifactVersion, CargoFingerprintIdentity, CargoFingerprintReplacement,
    CargoFingerprintRewrite,
};
pub(crate) use home_witness::proves_disjoint_mutations;
pub(crate) use lifecycle::Effect;
pub(crate) use programs::Program;
use programs::Programs;
pub use programs::{CargoProgram, CargoProgramCall};
pub use script::{
    CargoScriptCall, CargoScriptEnvironment, CargoScriptEpoch, CargoScriptExec,
    CargoScriptFileWrite, CargoScriptRole, CargoScripts,
};

pub(crate) const NAMES: [&str; 6] = [
    ".package-cache",
    ".package-cache-mutate",
    ".global-cache",
    ".global-cache-journal",
    ".global-cache-wal",
    ".global-cache-shm",
];

const LINKS: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_MAGICLINKS);
const PATH: OFlags = OFlags::PATH.union(OFlags::CLOEXEC);

/// The recorded Cargo home's directory identity, kind, permissions and owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CargoHomeIdentity {
    pub device: u64,
    pub inode: u64,
    /// File type and permission bits in the kernel's mode.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

impl From<Stat> for CargoHomeIdentity {
    fn from(stat: Stat) -> Self {
        Self {
            device: stat.st_dev,
            inode: stat.st_ino,
            mode: stat.st_mode,
            uid: stat.st_uid,
            gid: stat.st_gid,
        }
    }
}

/// Evidence for the exact Cargo home as one ancestor of a recorded input path.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CargoHomeWitness {
    #[serde(with = "crate::trace::wire_path")]
    path: PathBuf,
    identity: CargoHomeIdentity,
}

impl CargoHomeWitness {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn identity(&self) -> CargoHomeIdentity {
        self.identity
    }

    pub(crate) fn retained_path_bytes(&self) -> usize {
        self.path.capacity()
    }
}

/// A before-launch observation of the pinned Cargo program and its selected home.
#[derive(Clone)]
pub struct CargoBookkeeping {
    pub(crate) home: PathBuf,
    lockfile: Option<PathBuf>,
    pub(crate) scratch: Vec<PathBuf>,
    pub(crate) fingerprints: BTreeMap<PathBuf, CargoFingerprintIdentity>,
    pub(crate) build_locks: BuildLocks,
    pub(crate) cold_mount: Option<ColdCargoMount>,
    pub(crate) trusted_cargo_target: Option<TrustedCargoTarget>,
    pub(crate) programs: Programs,
    pub(crate) helper: PathBuf,
    pub(crate) streaming_producer: bool,
    pub(crate) script_target: Option<PathBuf>,
    directory: CargoHomeIdentity,
    files: [bool; NAMES.len()],
}

pub(crate) fn is_compiler_output(path: &Path) -> bool {
    let parent = path
        .parent()
        .and_then(Path::file_name)
        .and_then(std::ffi::OsStr::to_str);
    matches!(parent, Some("deps" | "out"))
        && matches!(
            path.extension().and_then(std::ffi::OsStr::to_str),
            Some("d" | "rmeta" | "rlib")
        )
}

impl CargoBookkeeping {
    /// Callers supply the executable from the pinned Cargo installation, never a launcher.
    /// The observer pins the toolchain images and refuses linked bookkeeping files.
    pub fn capture(home: PathBuf, program: PathBuf) -> io::Result<Self> {
        let home = direct(home)?;
        let programs = Programs::capture(direct(program)?)?;
        let root = directory(&home)?;
        let state = Self {
            directory: fstat(&root)?.into(),
            files: files(&root)?,
            home,
            lockfile: None,
            scratch: Vec::new(),
            fingerprints: BTreeMap::new(),
            build_locks: BuildLocks::default(),
            cold_mount: None,
            trusted_cargo_target: None,
            programs,
            helper: std::env::current_exe()?,
            streaming_producer: false,
            script_target: None,
        };
        Ok(state)
    }

    /// The held streaming helper execs the fastgate producer in the same process.
    /// Any Cargo projection through that transition requires a verified helper sample.
    pub fn with_streaming_producer(mut self) -> Self {
        self.streaming_producer = true;
        self
    }

    /// Retains build-script evidence for this exact declared Cargo build root.
    pub fn with_script_target(mut self, target: &Path) -> Self {
        self.script_target = direct(target.to_owned())
            .ok()
            .filter(|target| self.scratch.contains(target));
        self
    }

    /// Capture build lock identities for the declared Cargo target and selected profile.
    pub fn with_build_lock_profile(mut self, profile: Option<&str>) -> Self {
        self.build_locks = BuildLocks::capture(&self.scratch, profile);
        self
    }

    /// Optional proof for the one private target native Clippy uses on a cold check.
    pub fn with_cold_build_mount(mut self, created: Option<&ColdCargoMount>) -> Self {
        self.cold_mount = created
            .filter(|mount| self.scratch.iter().any(|target| target == mount.target()))
            .filter(|mount| matches!(mount.verify_start(), Ok(true)))
            .cloned();
        self
    }

    /// Add the workspace learned from pinned Cargo metadata and the build directories selected
    /// by this launch. An unverifiable path is never authorized for a filesystem question.
    pub fn with_filesystem_paths(mut self, workspace: Option<&Path>, scratch: &[PathBuf]) -> Self {
        self.lockfile = workspace.and_then(|root| direct(root.join("Cargo.lock")).ok());
        self.scratch = scratch
            .iter()
            .filter_map(|path| direct(path.clone()).ok())
            .collect();
        self
    }

    /// Enables retimed-output evidence only for an exact declared target whose creation record
    /// the caller has authenticated. Call after selecting the build directories.
    pub fn with_trusted_cargo_target(
        mut self,
        target: PathBuf,
        created: CargoTargetIdentity,
    ) -> Self {
        self.trusted_cargo_target = direct(target)
            .ok()
            .filter(|target| self.scratch.contains(target))
            .and_then(|target| TrustedCargoTarget::capture(target, created).ok());
        self
    }

    /// Carries exact single-link fingerprints from the caller's pre-launch artifact snapshot.
    /// A path outside the declared build directories cannot qualify.
    pub fn with_fingerprint_before(
        mut self,
        before: BTreeMap<PathBuf, CargoFingerprintIdentity>,
    ) -> Self {
        self.fingerprints = before;
        self
    }

    pub(crate) fn owns_filesystem_path(&self, path: &Path) -> bool {
        path.is_absolute()
            && !path.starts_with("/proc")
            && !path.starts_with("/sys")
            && !path.components().any(|part| part == Component::ParentDir)
            && (self.lockfile.as_deref() == Some(path)
                || path.starts_with(&self.home)
                || self.scratch.iter().any(|root| path.starts_with(root)))
    }

    pub(crate) fn index(&self, path: &Path) -> Option<usize> {
        let name = path.strip_prefix(&self.home).ok()?.to_str()?;
        NAMES.iter().position(|known| name == *known)
    }

    pub(crate) fn effects(&self) -> [Effect; NAMES.len()] {
        self.files.map(Effect::new)
    }

    pub(crate) fn verify(
        &self,
        effects: &[Effect; NAMES.len()],
    ) -> Result<Option<CargoHomeWitness>, String> {
        let root_error = |why| {
            format!(
                "could not resample Cargo home {}: {why}",
                self.home.display()
            )
        };
        let root = directory(&self.home).map_err(root_error)?;
        let after =
            CargoHomeIdentity::from(fstat(&root).map_err(io::Error::from).map_err(root_error)?);
        if (self.directory.device, self.directory.inode) != (after.device, after.inode) {
            return Err(format!(
                "Cargo home {} changed identity",
                self.home.display()
            ));
        }
        self.programs.verify()?;
        for (name, effect) in NAMES.into_iter().zip(effects) {
            let fault = |why| {
                format!(
                    "Cargo-home file {}: {why}{}",
                    self.home.join(name).display(),
                    effect.observed()
                )
            };
            effect.verify().map_err(&fault)?;
            file(&root, name)
                .map_err(|why| fault(format!("could not inspect it at retirement: {why}")))?;
        }
        Ok((self.directory == after).then(|| CargoHomeWitness {
            path: self.home.clone(),
            identity: self.directory,
        }))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity(u64, u64);

impl From<Stat> for Identity {
    fn from(stat: Stat) -> Self {
        Self(stat.st_dev, stat.st_ino)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Image {
    inode: Identity,
    changed: (i64, u64),
}

fn direct(path: PathBuf) -> io::Result<PathBuf> {
    if !path.is_absolute()
        || path == Path::new("/")
        || crate::forbidden(&path)
        || path.components().any(|part| part == Component::ParentDir)
    {
        return Err(invalid());
    }
    Ok(path.components().collect())
}

fn directory(path: &Path) -> io::Result<OwnedFd> {
    Ok(openat2(
        CWD,
        path,
        PATH | OFlags::DIRECTORY,
        Mode::empty(),
        LINKS,
    )?)
}

fn image(path: &Path, check_header: bool) -> io::Result<Image> {
    let stat = |fd| -> io::Result<_> {
        let stat = fstat(fd)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(invalid());
        }
        let changed = (stat.st_ctime, stat.st_ctime_nsec);
        Ok(Image {
            inode: stat.into(),
            changed,
        })
    };
    let opened = openat2(CWD, path, PATH, Mode::empty(), LINKS)?;
    let observed = stat(opened.as_fd())?;
    if check_header {
        let file = openat2(
            CWD,
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            LINKS,
        )?;
        if stat(file.as_fd())? != observed {
            return Err(invalid());
        }
        let mut prefix = [0; 4];
        File::from(file).read_exact(&mut prefix)?;
        if prefix != *b"\x7fELF" {
            return Err(invalid());
        }
    }
    Ok(observed)
}

fn files(root: impl AsFd) -> io::Result<[bool; NAMES.len()]> {
    let mut found = [false; NAMES.len()];
    for (slot, name) in found.iter_mut().zip(NAMES) {
        *slot = file(&root, name)?.is_some();
    }
    Ok(found)
}

fn file(root: impl AsFd, name: &str) -> io::Result<Option<Identity>> {
    match openat2(
        root,
        name,
        PATH,
        Mode::empty(),
        LINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV,
    ) {
        Ok(file) => regular_identity(file).map(Some),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn regular_identity(file: impl AsFd) -> io::Result<Identity> {
    let stat = fstat(file)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1 {
        return Err(io::Error::other("expected a regular file with one link"));
    }
    Ok(stat.into())
}

fn invalid() -> io::Error {
    io::Error::other("Cargo bookkeeping identity could not be verified")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::QuestionLog;
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    #[test]
    fn the_worker_wire_keeps_cargo_home_bytes_and_call_identities() {
        let home = CargoHomeWitness {
            path: OsString::from_vec(b"/cargo/\xff".to_vec()).into(),
            identity: CargoHomeIdentity {
                device: 11,
                inode: 33,
                mode: 0o40700,
                uid: 1000,
                gid: 1001,
            },
        };
        let log =
            QuestionLog::from_parts("/checkout".into(), "/checkout".into(), vec![], vec![], 0)
                .with_verified_cargo_calls(vec![(7, 29), (2, 31)])
                .with_cargo_home(Some(home));
        let encoded = serde_json::to_vec(&log).unwrap();
        let decoded: QuestionLog = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, log);
        assert!(decoded.verified_cargo_call(7, 29));
        assert!(!decoded.verified_cargo_call(7, 31));
    }
}
