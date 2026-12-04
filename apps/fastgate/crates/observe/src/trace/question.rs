//! The narrow recorder's question log: every path call of a closed launch's process tree, in the
//! order the calls ended, with where each started, what it asked and its exact outcome.

mod cargo;
mod cwd;
mod decode;
mod devices;
pub use devices::OpenedDevices;
mod directory;
mod launch;
pub(super) use launch::startup_boundary;
mod output;
mod procfs;
mod report;
mod rules;
mod scratch;
pub(crate) use scratch::PrivateScratch;
mod socket;
mod start;
mod table;
mod transport;
pub(super) use decode::record;
pub(crate) use transport::path as wire_path;

use super::Parsed;
use crate::{
    CargoCompilerOverwrite, CargoFingerprintRewrite, CargoHomeWitness, CargoOutputReplacement,
    CargoProgramCall, CargoScripts, ColdCargoMount, Unkeyable,
};
use std::{
    collections::BTreeSet,
    ops::Bound,
    path::{Path, PathBuf},
};

/// The questions one traced command asked of the file tree. A log exists only for a trace that
/// ended complete: every process exited, every call returned and every line was read.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QuestionLog {
    #[serde(with = "transport::path")]
    root: PathBuf,
    #[serde(with = "transport::path")]
    cwd: PathBuf,
    questions: Vec<Question>,
    outputs: Vec<Question>,
    projected_openings: Vec<Question>,
    go_startup_probes: Vec<(u64, u64)>,
    verified_cargo_calls: Option<Box<CargoCalls>>,
    unmarked_groups: usize,
    recorded_launches: Option<Box<LaunchSamples>>,
    launch_payload: Option<u64>,
    launch_events: Vec<launch::Event>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scratch_evidence: Option<Box<scratch::Evidence>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    directory_anchors: Option<Box<directory::Orders>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opened_devices: Option<Box<OpenedDevices>>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct LaunchSamples {
    digests: Vec<[u8; 32]>,
    no_controlling_terminal: bool,
}

impl LaunchSamples {
    fn new(digests: Vec<[u8; 32]>) -> Box<Self> {
        Box::new(Self {
            digests,
            no_controlling_terminal: false,
        })
    }

    fn bytes(&self) -> Option<usize> {
        self.digests
            .capacity()
            .checked_mul(size_of::<[u8; 32]>())?
            .checked_add(size_of::<Self>())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct CargoCalls {
    calls: Box<[(u64, u32)]>,
    home: Option<CargoHomeWitness>,
    #[serde(skip)]
    mount: Option<ColdCargoMount>,
    #[serde(skip)]
    fingerprints: Vec<CargoFingerprintRewrite>,
    #[serde(skip)]
    programs: Vec<CargoProgramCall>,
    #[serde(skip)]
    output_replacements: Vec<CargoOutputReplacement>,
    #[serde(skip)]
    compiler_overwrites: Vec<CargoCompilerOverwrite>,
    #[serde(skip)]
    scripts: Option<Box<CargoScripts>>,
}

impl CargoCalls {
    fn pack(mut calls: Vec<(u64, u32)>, home: Option<CargoHomeWitness>) -> Option<Box<Self>> {
        calls.sort_unstable();
        calls.dedup();
        (!calls.is_empty() || home.is_some()).then(|| {
            Box::new(Self {
                calls: calls.into_boxed_slice(),
                home,
                mount: None,
                fingerprints: Vec::new(),
                programs: Vec::new(),
                output_replacements: Vec::new(),
                compiler_overwrites: Vec::new(),
                scripts: None,
            })
        })
    }

    fn bytes(&self) -> Option<usize> {
        let fingerprints = self.fingerprints.iter().try_fold(
            self.fingerprints
                .capacity()
                .checked_mul(size_of::<CargoFingerprintRewrite>())?,
            |total, proof| total.checked_add(proof.retained_bytes()?),
        )?;
        let replacements = self.output_replacements.iter().try_fold(
            self.output_replacements
                .capacity()
                .checked_mul(size_of::<CargoOutputReplacement>())?,
            |total, proof| total.checked_add(proof.retained_bytes()?),
        )?;
        let overwrites = self.compiler_overwrites.iter().try_fold(
            self.compiler_overwrites
                .capacity()
                .checked_mul(size_of::<CargoCompilerOverwrite>())?,
            |total, proof| total.checked_add(proof.retained_bytes()?),
        )?;
        let scripts = match &self.scripts {
            Some(scripts) => scripts
                .retained_bytes()?
                .checked_add(size_of::<CargoScripts>())?,
            None => 0,
        };
        self.calls
            .len()
            .checked_mul(size_of::<(u64, u32)>())?
            .checked_add(size_of::<Self>())?
            .checked_add(
                self.home
                    .as_ref()
                    .map_or(0, CargoHomeWitness::retained_path_bytes),
            )?
            .checked_add(
                self.mount
                    .as_ref()
                    .map_or(0, ColdCargoMount::retained_bytes),
            )?
            .checked_add(fingerprints)?
            .checked_add(replacements)?
            .checked_add(overwrites)?
            .checked_add(scripts)?
            .checked_add(
                self.programs
                    .capacity()
                    .checked_mul(size_of::<CargoProgramCall>())?,
            )
    }
}

impl QuestionLog {
    /// The in-memory script execs and process ownership established by the closed recorder.
    pub fn cargo_scripts(&self) -> Option<&CargoScripts> {
        self.verified_cargo_calls.as_deref()?.scripts.as_deref()
    }

    #[must_use]
    pub fn with_cargo_scripts(mut self, scripts: Option<CargoScripts>) -> Self {
        if let Some(proof) = &mut self.verified_cargo_calls {
            proof.scripts = scripts.map(Box::new);
        }
        self
    }

    /// A log made from its parts, for a reader that replays or tests a log it did not record.
    /// The parts are kept as given, so a log made this way proves nothing about a closed launch:
    /// only [`crate::Trace::finish_narrow`] and a narrow recorder's evidence give a recorded one.
    pub fn from_parts(
        root: PathBuf,
        cwd: PathBuf,
        questions: Vec<Question>,
        outputs: Vec<Question>,
        unmarked_groups: usize,
    ) -> Self {
        Self {
            root,
            cwd,
            questions,
            outputs,
            projected_openings: Vec::new(),
            go_startup_probes: Vec::new(),
            verified_cargo_calls: None,
            unmarked_groups,
            recorded_launches: None,
            launch_payload: None,
            launch_events: Vec::new(),
            scratch_evidence: None,
            directory_anchors: None,
            opened_devices: None,
        }
    }

    /// The checkout the trace was started for.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The working directory the first process started in.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Every question, in call order. The questions of one call share its order and follow its
    /// argument order, such as a rename's old name before its new one.
    pub fn questions(&self) -> &[Question] {
        &self.questions
    }

    /// The opens that made a new file exclusively, with `O_CREAT` and `O_EXCL` or with
    /// `O_TMPFILE`, before the run asked anything about its name. Each made the run's own output,
    /// so it is not a question. Their orders are counted with the questions', so a later question
    /// about an output can be told apart from one asked before it was made. The directories above
    /// an output are not questions either.
    pub fn outputs(&self) -> &[Question] {
        &self.outputs
    }

    /// Successful opens omitted from the shape while binding a recorded launch.
    pub fn projected_openings(&self) -> &[Question] {
        &self.projected_openings
    }

    /// Heap storage for the question buffers and their metadata, apart from a question's strings.
    pub fn retained_vector_bytes(&self) -> Option<usize> {
        let questions = [
            self.questions.capacity(),
            self.outputs.capacity(),
            self.projected_openings.capacity(),
        ]
        .into_iter()
        .try_fold(0_usize, usize::checked_add)?;
        [
            questions.checked_mul(size_of::<Question>())?,
            self.go_startup_probes
                .capacity()
                .checked_mul(size_of::<(u64, u64)>())?,
            self.verified_cargo_calls
                .as_deref()
                .map_or(Some(0), CargoCalls::bytes)?,
            self.recorded_launches
                .as_deref()
                .map_or(Some(0), LaunchSamples::bytes)?,
            self.launch_events
                .capacity()
                .checked_mul(size_of::<launch::Event>())?,
            self.scratch_evidence
                .as_ref()
                .map_or(Some(0), |proof| proof.retained_bytes())?,
            self.directory_anchors
                .as_ref()
                .map_or(Some(0), |proof| proof.retained_bytes())?,
            self.opened_devices
                .as_ref()
                .map_or(Some(0), |devices| devices.retained_bytes())?,
        ]
        .into_iter()
        .try_fold(0_usize, usize::checked_add)
    }

    /// Successful exec and mountinfo open orders from matching Go CPU startup sequences.
    /// The walker must still prove the executable uses the matching Go runtime.
    pub fn go_startup_probes(&self) -> &[(u64, u64)] {
        &self.go_startup_probes
    }

    /// Whether the recorder verified the producer of this call as part of the Cargo lineage.
    pub fn verified_cargo_call(&self, order: u64, pid: u32) -> bool {
        self.verified_cargo_calls()
            .binary_search(&(order, pid))
            .is_ok()
    }

    /// Recorded Cargo producer calls in `(order, pid)` order, for a caller joining child logs.
    pub fn verified_cargo_calls(&self) -> &[(u64, u32)] {
        self.verified_cargo_calls
            .as_deref()
            .map_or(&[], |proof| &proof.calls)
    }

    /// Carries the recorder's `(order, pid)` evidence into a joined or replayed log.
    #[must_use]
    pub fn with_verified_cargo_calls(mut self, calls: Vec<(u64, u32)>) -> Self {
        let home = self
            .verified_cargo_calls
            .take()
            .and_then(|proof| proof.home);
        self.verified_cargo_calls = CargoCalls::pack(calls, home);
        self
    }

    /// The verified exact Cargo home, when this log proves its directory metadata.
    pub fn cargo_home(&self) -> Option<&CargoHomeWitness> {
        self.verified_cargo_calls.as_ref()?.home.as_ref()
    }

    /// Carries an independently verified Cargo-home witness into a joined log.
    #[must_use]
    pub fn with_cargo_home(mut self, home: Option<CargoHomeWitness>) -> Self {
        if let Some(proof) = &mut self.verified_cargo_calls {
            proof.home = home;
        } else {
            self.verified_cargo_calls = CargoCalls::pack(Vec::new(), home);
        }
        self
    }

    /// The declared target's recorded empty-directory mount proof.
    pub fn cold_cargo_mount(&self) -> Option<&ColdCargoMount> {
        self.verified_cargo_calls.as_ref()?.mount.as_ref()
    }

    /// Carries the live mount observation into a joined log.
    #[must_use]
    pub fn with_cold_cargo_mount(mut self, mount: Option<ColdCargoMount>) -> Self {
        if let Some(proof) = &mut self.verified_cargo_calls {
            proof.mount = mount;
        }
        self
    }

    /// Exact old fingerprints whose replacement was witnessed by the closed recorder.
    pub fn cargo_fingerprints(&self) -> &[CargoFingerprintRewrite] {
        self.verified_cargo_calls
            .as_deref()
            .map_or(&[], |proof| &proof.fingerprints)
    }

    /// Preserves closed recorder evidence when joining child logs.
    #[must_use]
    pub fn with_cargo_fingerprints(mut self, fingerprints: Vec<CargoFingerprintRewrite>) -> Self {
        if let Some(proof) = &mut self.verified_cargo_calls {
            proof.fingerprints = fingerprints;
        }
        self
    }

    /// Exact compiler outputs whose new file and temporary namespace were proved by the trace.
    pub fn cargo_output_replacements(&self) -> &[CargoOutputReplacement] {
        self.verified_cargo_calls
            .as_deref()
            .map_or(&[], |proof| &proof.output_replacements)
    }

    /// Preserves compiler output evidence when joining closed child logs.
    #[must_use]
    pub fn with_cargo_output_replacements(
        mut self,
        replacements: Vec<CargoOutputReplacement>,
    ) -> Self {
        if let Some(proof) = &mut self.verified_cargo_calls {
            proof.output_replacements = replacements;
        }
        self
    }

    /// Compiler dep-info outputs overwritten by the exact compiler declaring their paths.
    pub fn cargo_compiler_overwrites(&self) -> &[CargoCompilerOverwrite] {
        self.verified_cargo_calls
            .as_deref()
            .map_or(&[], |proof| &proof.compiler_overwrites)
    }

    /// Preserves compiler dep-info evidence when joining closed child logs.
    #[must_use]
    pub fn with_cargo_compiler_overwrites(
        mut self,
        overwrites: Vec<CargoCompilerOverwrite>,
    ) -> Self {
        if let Some(proof) = &mut self.verified_cargo_calls {
            proof.compiler_overwrites = overwrites;
        }
        self
    }

    /// Exact program identities and executable epochs of the closed trace's Cargo calls.
    pub fn cargo_program_calls(&self) -> &[CargoProgramCall] {
        self.verified_cargo_calls
            .as_deref()
            .map_or(&[], |proof| &proof.programs)
    }

    /// Preserves the executable epochs when joining closed child logs.
    #[must_use]
    pub fn with_cargo_program_calls(mut self, mut calls: Vec<CargoProgramCall>) -> Self {
        if let Some(proof) = &mut self.verified_cargo_calls {
            calls.sort_unstable_by_key(|call| (call.order, call.pid));
            calls.dedup();
            proof.programs = calls;
        }
        self
    }

    /// How many fanotify groups the tree made. A group reports nothing until it is marked, and a
    /// mark refuses the log, so each of these stayed silent.
    pub fn unmarked_groups(&self) -> usize {
        self.unmarked_groups
    }

    /// Digests of measured launch attributes, in producer order. A missing value means at least
    /// one producer did not prove its recorded context.
    pub fn recorded_launches(&self) -> Option<&[[u8; 32]]> {
        self.recorded_launches
            .as_ref()
            .map(|samples| samples.digests.as_slice())
    }

    /// Whether the complete trace proves that this directory opened only for path resolution.
    pub fn is_directory_anchor(&self, order: u64) -> bool {
        self.directory_anchors
            .as_ref()
            .is_some_and(|anchors| anchors.contains(order))
    }

    /// The character device number that every recorded open of `path`, a direct entry of the
    /// kernel's device directory, received when it returned.
    pub fn opened_device(&self, path: &Path) -> Option<(u32, u32)> {
        self.opened_devices.as_ref()?.number(path)
    }

    /// The device numbers the recorded opens received, for a caller joining child logs.
    pub fn opened_devices(&self) -> Option<&OpenedDevices> {
        self.opened_devices.as_deref()
    }

    /// Keeps the device numbers that the opens of joined logs received.
    #[must_use]
    pub fn with_opened_devices(mut self, devices: OpenedDevices) -> Self {
        self.opened_devices = (!devices.is_empty()).then(|| Box::new(devices));
        self
    }

    /// The successful payload exec proved by the recorder's launch boundary.
    pub fn recorded_payload_exec(&self) -> Option<&Question> {
        let order = self.launch_payload?;
        self.questions
            .iter()
            .find(|q| q.order == order && q.act == Act::Exec && q.outcome.is_ok())
    }

    /// Preserves already measured launch proofs when concatenating retired producer logs.
    #[must_use]
    pub fn with_launch_evidence(
        mut self,
        launches: Option<Vec<[u8; 32]>>,
        projected_openings: Vec<Question>,
        go_startup_probes: Vec<(u64, u64)>,
    ) -> Self {
        self.recorded_launches = launches.map(LaunchSamples::new);
        self.projected_openings = projected_openings;
        self.go_startup_probes = go_startup_probes;
        self
    }
}

/// One path that one call named. A call that named two paths, such as `rename`, gives two.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Question {
    /// The call's place in the log, counted from 0 in the order the calls returned.
    pub order: u64,
    pub pid: u32,
    /// The system call, as strace names it, or the equivalent path operation when a call
    /// depends on a link the recorder independently checked.
    pub call: &'static str,
    pub act: Act,
    /// Where `path` starts.
    pub base: Base,
    /// The path exactly as the process passed it. Empty when the call named its descriptor
    /// itself, as `fchdir`, `getdents` and an `AT_EMPTY_PATH` call do. A path through a traced
    /// process's own `/proc` link is given as where the link leads: `root` as `/` and `cwd` as
    /// that process's working directory, each with the rest of the path, and `exe` or `fd/<n>`
    /// as the kernel's name for the descriptor the open returned.
    #[serde(with = "transport::path")]
    pub path: PathBuf,
    /// Whether the kernel follows a link in the last component.
    pub follow: Follow,
    /// The call's flags as strace printed them, joined by `|`: open flags, an access mask and
    /// its lookup flags, the `AT_` flags of other calls, or empty.
    pub flags: String,
    pub outcome: Outcome,
    /// strace's name for the descriptor a successful open returned. `None` for a call that
    /// returns no descriptor, or a failed one.
    pub kernel: Option<Kernel>,
}

impl Question {
    /// Whether the call's flags include `name`, such as `O_CREAT` or `AT_EMPTY_PATH`.
    pub fn flag(&self, name: &str) -> bool {
        self.flags.split('|').any(|flag| flag == name)
    }

    /// Whether this is one of Linux's access probes.
    pub fn is_access(&self) -> bool {
        self.act == Act::Stat && matches!(self.call, "access" | "faccessat" | "faccessat2")
    }

    /// A successful advisory lock operation on the descriptor itself.
    pub fn is_advisory_lock(&self) -> bool {
        self.act == Act::Change
            && self.outcome.is_ok()
            && matches!(self.base, Base::Descriptor(_))
            && self.path.as_os_str().is_empty()
            && (self.call == "flock"
                || matches!(self.call, "fcntl" | "fcntl64") && fcntl_lock(&self.flags))
    }

    /// A successful read-write open whose closed Cargo trace proved no write to the input.
    pub fn is_unchanged_cargo_open(&self) -> bool {
        self.act == Act::Open && self.outcome.is_ok() && self.flag(cargo::writable::UNCHANGED)
    }

    /// Decodes the permission mask of an access call whose kernel lookup flags we can replay.
    pub fn access_request(&self) -> Option<AccessRequest> {
        if !self.is_access() {
            return None;
        }
        let mut mode = 0;
        let mut exists = false;
        for flag in self.flags.split('|') {
            match flag {
                "F_OK" | "0" => exists = true,
                "X_OK" => mode |= fastgate_tree::AccessMode::EXECUTE.bits(),
                "W_OK" => mode |= fastgate_tree::AccessMode::WRITE.bits(),
                "R_OK" => mode |= fastgate_tree::AccessMode::READ.bits(),
                "AT_EACCESS" | "AT_SYMLINK_NOFOLLOW" if self.call == "faccessat2" => {}
                _ => return None,
            }
        }
        match (exists, fastgate_tree::AccessMode::from_bits(mode)) {
            (true, None) => Some(AccessRequest::Exists),
            (false, Some(mode)) => Some(AccessRequest::Permission(mode)),
            _ => None,
        }
    }
}

fn fcntl_lock(command: &str) -> bool {
    matches!(
        command,
        "F_SETLK" | "F_SETLK64" | "F_SETLKW" | "F_SETLKW64" | "F_OFD_SETLK" | "F_OFD_SETLKW"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessRequest {
    Exists,
    Permission(fastgate_tree::AccessMode),
}

/// What a call did with the object its path names.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Act {
    /// Opened it: `open`, `openat`, `openat2` or `creat`. The flags say for what.
    Open,
    /// Read its metadata or checked access to it: the stat and access families.
    Stat,
    /// Read its target as a link: `readlink` and `readlinkat`.
    ReadLink,
    /// Read its extended attributes: `getxattr`, `listxattr` and their link forms.
    Attributes,
    /// Read its file system's figures: `statfs`.
    FileSystem,
    /// Executed it: `execve` and `execveat`.
    Exec,
    /// Made it the working directory: `chdir` and `fchdir`.
    Chdir,
    /// Read its entries through a descriptor: `getdents` and `getdents64`.
    List,
    /// Changed it or its name: creating, removing, renaming, linking, truncating, allocating,
    /// cloning into it, or changing its mode, owner, times or attributes.
    Change,
}

/// Where a call's path starts, as it was when the call ran.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Base {
    /// The path is absolute, so it starts at `/` whatever the call's directory.
    Root,
    /// The calling process's working directory. For an `*at` call given `AT_FDCWD` it is the
    /// kernel's name that strace printed. For a call with no directory argument it is the log's
    /// own record, which follows `chdir` and `fchdir` from the first process's working
    /// directory, so it may hold links and `..` that the kernel resolved at the change.
    Cwd(#[serde(with = "transport::path")] PathBuf),
    /// A directory descriptor, by the kernel's name for it when the call was printed. A call that
    /// names its descriptor itself has this base and an empty path.
    Descriptor(#[serde(with = "transport::path")] PathBuf),
}

impl Base {
    /// The absolute directory the path starts from.
    pub fn directory(&self) -> &Path {
        match self {
            Self::Root => Path::new("/"),
            Self::Cwd(path) | Self::Descriptor(path) => path,
        }
    }
}

/// Whether the kernel follows a link in a call's last component. Links in earlier components are
/// always followed.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Follow {
    Follow,
    NoFollow,
}

/// How a call returned.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Outcome {
    Ok,
    /// Failed with this error, by its name, such as `ENOENT` or `ENOTDIR`.
    Error(String),
}

impl Outcome {
    /// Reads strace's return text. `None` for a result strace could not give, such as `?`.
    pub(crate) fn parse(result: &str) -> Option<Self> {
        if let Some(error) = result.strip_prefix("-1 ") {
            let name = error.split_once(' ').map_or(error, |(name, _)| name);
            let valid = name.len() > 1
                && name.starts_with('E')
                && name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
            return valid.then(|| Self::Error(name.to_owned()));
        }
        (!result.is_empty() && !result.starts_with(['-', '?'])).then_some(Self::Ok)
    }

    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok)
    }

    /// The error's name, when the call failed.
    pub fn errno(&self) -> Option<&str> {
        match self {
            Self::Ok => None,
            Self::Error(name) => Some(name),
        }
    }
}

/// Kernel evidence carried separately from the path a syscall asked about.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Kernel {
    /// The object's path. A real name may end in ` (deleted)`.
    Path(#[serde(with = "transport::path")] PathBuf),
    /// A file that had no name left when strace printed it: an `O_TMPFILE` file, or one removed
    /// while open. The path is its last name.
    Deleted(#[serde(with = "transport::path")] PathBuf),
    /// An object with no path, such as a pipe, a socket or an anonymous inode, as strace names it.
    Object(String),
    /// The filesystem type and mount flags reported to verified Cargo by a successful statfs.
    FileSystem { magic: u64, flags: u64 },
}

impl Kernel {
    /// The object's path, for a named one.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Path(path) => Some(path),
            Self::Deleted(_) | Self::Object(_) | Self::FileSystem { .. } => None,
        }
    }
}

/// The log while the stream is read. Each question carries the stream position of the line that
/// ended its call until the log is finished.
pub(super) struct Asked {
    root: PathBuf,
    cwd: PathBuf,
    questions: Vec<Question>,
    outputs: Vec<Question>,
    /// Every path a question named, as spelled and by the kernel's name, with `.` removed.
    named: BTreeSet<PathBuf>,
    /// Files and directories the run made new, which hold only what it wrote.
    owned: BTreeSet<PathBuf>,
    /// What an owned directory holds that the run did not make: a name a rename or a link filled
    /// from elsewhere.
    foreign: BTreeSet<PathBuf>,
    /// The socket addresses the tree bound.
    bound: BTreeSet<socket::Address>,
    groups: usize,
    clock: cwd::Clock,
    /// The directories the unit's tools keep their own work in, by real path.
    scratch: Vec<PathBuf>,
    cargo: Option<cargo::Bookkeeping>,
    launch_payload: Option<u64>,
    cargo_calls: Vec<(u64, u32)>,
    cargo_programs: Vec<CargoProgramCall>,
    launch_events: Vec<launch::Event>,
    scratch_evidence: scratch::Evidence,
    directories: directory::Uses,
    devices: OpenedDevices,
}

impl Asked {
    pub(super) fn new(
        root: PathBuf,
        cwd: PathBuf,
        scratch: Vec<PathBuf>,
        cargo: Option<crate::CargoBookkeeping>,
    ) -> Self {
        Self {
            root,
            cwd,
            questions: Vec::new(),
            outputs: Vec::new(),
            named: BTreeSet::new(),
            owned: BTreeSet::new(),
            foreign: BTreeSet::new(),
            bound: BTreeSet::new(),
            groups: 0,
            clock: cwd::Clock::default(),
            scratch,
            cargo: cargo.map(cargo::Bookkeeping::new),
            launch_payload: None,
            cargo_calls: Vec::new(),
            cargo_programs: Vec::new(),
            launch_events: Vec::new(),
            scratch_evidence: scratch::Evidence::default(),
            directories: directory::Uses::default(),
            devices: OpenedDevices::default(),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.questions.len() + self.outputs.len()
    }

    /// The case bootstrap has already matched this line to the expected helper and program.
    pub(super) fn mark_case_payload(&mut self, order: u64) -> Option<()> {
        let exec = self.questions.last()?;
        if exec.order != order || exec.act != Act::Exec || !exec.outcome.is_ok() {
            return None;
        }
        self.launch_payload = Some(order);
        Some(())
    }

    pub(super) fn cargo_inherit(&mut self, parent: u32, child: u32, share_files: bool) {
        if let Some(cargo) = self.cargo.as_mut() {
            cargo.inherit(parent, child, share_files);
        }
    }

    pub(super) fn cargo_exit(&mut self, pid: u32) {
        if let Some(cargo) = &mut self.cargo {
            cargo.exit(pid);
        }
    }

    fn push(&mut self, question: Question) {
        self.named.insert(target(&question));
        if let Some(Kernel::Path(path)) = &question.kernel {
            self.named.insert(normal(path));
        }
        self.remember_cargo(&question);
        self.questions.push(question);
    }

    fn push_output(&mut self, question: Question) {
        self.remember_cargo(&question);
        self.outputs.push(question);
    }

    fn remember_cargo(&mut self, question: &Question) {
        if let Some(cargo) = &mut self.cargo {
            cargo.script_call(question.order, question.pid);
            if let Some(call) = cargo.program_call(question) {
                self.cargo_calls.push((call.order, call.pid));
                self.cargo_programs.push(call);
            }
        }
    }

    /// Whether a question so far named `path` or a path under it, whose lookup crossed it.
    fn named(&self, path: &Path) -> bool {
        self.named
            .range::<Path, _>((Bound::Included(path), Bound::Unbounded))
            .next()
            .is_some_and(|named| named.starts_with(path))
    }

    /// Orders the questions by the line that ended each call. A child's first calls can be read
    /// after its parent's `clone` returns although they ended before it, and a call that a
    /// later line resumed ended at that line.
    fn finish(mut self, verified: bool) -> QuestionLog {
        self.questions.sort_by_key(|question| question.order);
        self.outputs.sort_by_key(|question| question.order);
        let (mut replacements, mut overwrites) = if verified {
            self.cargo
                .as_mut()
                .map_or_else(Default::default, cargo::Bookkeeping::compiler_artifacts)
        } else {
            Default::default()
        };
        let mut scripts = verified.then(|| self.cargo.as_mut()?.scripts()).flatten();
        let mut lines: Vec<u64> = self
            .questions
            .iter()
            .chain(&self.outputs)
            .map(|question| question.order)
            .chain(self.launch_events.iter().map(|event| event.order))
            .chain(self.scratch_evidence.starts.values().copied())
            .chain(
                replacements
                    .iter()
                    .filter_map(|proof| proof.write().map(|(order, _)| order)),
            )
            .collect();
        if let Some(scripts) = &scripts {
            lines.extend(
                scripts
                    .file_writes
                    .iter()
                    .flat_map(|write| [write.start, write.order]),
            );
        }
        lines.sort_unstable();
        lines.dedup();
        if !verified {
            self.cargo_calls = Vec::new();
            self.cargo_programs = Vec::new();
        }
        for call in &mut self.cargo_programs {
            call.order = lines.partition_point(|&line| line < call.order) as u64;
            call.exec_order = lines.partition_point(|&line| line < call.exec_order) as u64;
        }
        for order in self
            .questions
            .iter_mut()
            .chain(&mut self.outputs)
            .map(|q| &mut q.order)
            .chain(self.launch_events.iter_mut().map(|event| &mut event.order))
            .chain(self.cargo_calls.iter_mut().map(|(order, _)| order))
        {
            *order = lines.partition_point(|&line| line < *order) as u64;
        }
        let launch_payload = self
            .launch_payload
            .map(|order| lines.partition_point(|&line| line < order) as u64);
        let directory_anchors = self
            .directories
            .anchors(&self.questions, self.scratch_evidence.root.as_deref());
        let scratch_evidence = self.scratch_evidence.root.is_some().then(|| {
            self.scratch_evidence.renumber(&lines);
            Box::new(self.scratch_evidence)
        });
        let mount = verified
            .then(|| self.cargo.as_ref()?.cold_mount())
            .flatten()
            .map(|mut proof| {
                proof.renumber(&lines);
                proof
            });
        let mut fingerprints = Vec::new();
        if verified && let Some(cargo) = &mut self.cargo {
            fingerprints = cargo.fingerprint_rewrites();
            fingerprints.retain_mut(|proof| {
                proof
                    .map_orders(|order| lines.binary_search(&order).ok().map(|index| index as u64))
                    .is_some()
            });
        }
        replacements.retain_mut(|proof| {
            proof
                .map_orders(|order| lines.binary_search(&order).ok().map(|index| index as u64))
                .is_some()
        });
        overwrites.retain_mut(|proof| {
            proof
                .map_orders(|order| lines.binary_search(&order).ok().map(|index| index as u64))
                .is_some()
        });
        if let Some(recorded) = &mut scripts
            && recorded
                .map_orders(|order| lines.binary_search(&order).ok().map(|index| index as u64))
                .is_none()
        {
            scripts = None;
        }
        QuestionLog {
            root: self.root,
            cwd: self.cwd,
            questions: self.questions,
            outputs: self.outputs,
            projected_openings: Vec::new(),
            go_startup_probes: Vec::new(),
            verified_cargo_calls: CargoCalls::pack(self.cargo_calls, None),
            unmarked_groups: self.groups,
            recorded_launches: None,
            launch_payload,
            launch_events: self.launch_events,
            scratch_evidence,
            directory_anchors,
            opened_devices: None,
        }
        .with_opened_devices(self.devices)
        .with_cold_cargo_mount(mount)
        .with_cargo_program_calls(self.cargo_programs)
        .with_cargo_fingerprints(fingerprints)
        .with_cargo_output_replacements(replacements)
        .with_cargo_compiler_overwrites(overwrites)
        .with_cargo_scripts(scripts)
    }
}

/// The absolute path a question names, with `.` removed. `..` stays, because only the tree can
/// say where it leads.
fn target(question: &Question) -> PathBuf {
    normal(&question.base.directory().join(&question.path))
}

fn normal(path: &Path) -> PathBuf {
    path.components().collect()
}

/// Whether `path` holds no `..`, so a prefix of it names a directory it is under.
fn plain(path: &Path) -> bool {
    !path
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
}

impl Parsed {
    /// The private trace proves that the initial exec failed and its process exited before it
    /// opened a payload image. An incomplete or undecodable trace cannot make that claim.
    pub(crate) fn only_failed_exec(&self, exit: Option<i32>) -> bool {
        self.gap.is_none()
            && self.faults.is_empty()
            && self.matches_exit(exit)
            && self.questions.as_ref().is_some_and(|asked| {
                asked.outputs.is_empty()
                    && matches!(asked.questions.as_slice(), [question]
                        if question.act == Act::Exec && question.outcome.errno().is_some())
            })
    }

    /// The finished log of a narrow trace whose first process exited with `exit`, or the first
    /// reason it cannot give one.
    pub(crate) fn into_questions(self, exit: Option<i32>) -> Result<QuestionLog, Unkeyable> {
        self.into_questions_with_cargo_launch(exit, None)
    }

    pub(crate) fn into_questions_with_cargo_launch(
        self,
        exit: Option<i32>,
        launch: Option<&fastgate_process::process::capture::RecordedLaunchFacts>,
    ) -> Result<QuestionLog, Unkeyable> {
        if let Some(gap) = self.gap {
            return Err(Unkeyable::UnsupportedOperation(gap));
        }
        if !self.matches_exit(exit) {
            return Err(Unkeyable::IncompleteTrace);
        }
        if let Some(why) = self.faults.into_iter().next() {
            return Err(why);
        }
        let mut asked = self.questions.ok_or(Unkeyable::IncompleteTrace)?;
        if asked
            .cargo
            .as_ref()
            .is_some_and(|cargo| !cargo.mark_writable_inputs(&mut asked.questions))
        {
            return Err(Unkeyable::UnsupportedOperation(output::REWRITE.into()));
        }
        let home = asked
            .cargo
            .as_ref()
            .map(|cargo| cargo.verify(launch))
            .transpose()
            .map_err(|why| {
                Unkeyable::UnsupportedOperation(format!(
                    "Cargo bookkeeping identity could not be verified: {why}"
                ))
            })?
            .flatten()
            .filter(|home| {
                !asked.cargo_calls.is_empty()
                    && crate::cargo::proves_disjoint_mutations(
                        home,
                        asked.questions.iter().chain(&asked.outputs),
                    )
            });
        let log = asked.finish(true).with_cargo_home(home);
        launch::unmeasurable_access_context(&log.launch_events, &log.questions)?;
        Ok(log)
    }

    /// The finished log of a narrow trace, whatever its faults, for a recorder that keeps them
    /// beside it.
    pub(crate) fn take_questions(&mut self) -> Option<QuestionLog> {
        self.questions.take().map(|asked| asked.finish(false))
    }

    pub(crate) fn narrow(&self) -> bool {
        self.questions.is_some()
    }
}
