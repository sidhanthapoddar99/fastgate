//! The kernel resolves writes against this mount tree for every prepare.

use super::{PREPARE_EXEC, Root, entry, take_text, verify_pipe_or_null};
use crate::deadline::MonotonicDeadline;
use crate::sandbox::launch::{Control, EXECUTE, namespace_prefix, receive_descriptors};
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};

mod exclude;
mod query;
mod watch;
use exclude::ExcludedViews;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, StatxFlags};
use rustix::io::{self as rxio, FdFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::{ffi::OsStringExt, net::UnixStream, process::ExitStatusExt},
    },
    path::{Component, Path, PathBuf},
    process::{Command, ExitCode, ExitStatus, Stdio},
};
use watch::{MountChanged, MountWatch};

const HELPER: &str = "/dev/fast-gate-prepare-exec";
const DEVICES: &[(&str, u32)] = &[
    ("null", 3),
    ("zero", 5),
    ("full", 7),
    ("random", 8),
    ("urandom", 9),
];
const CHECK: u8 = 2;

#[derive(Serialize, Deserialize)]
struct Setup {
    host_mount_namespace: u64,
    host_pid_namespace: u64,
    writable: Vec<Grant>,
    devices: Vec<Device>,
    excluded: ExcludedViews,
    env: Vec<OsString>,
    started: std::time::Duration,
    cutoff: MonotonicDeadline,
}

#[derive(Serialize, Deserialize)]
struct Grant {
    path: PathBuf,
    device: u64,
    inode: u64,
}

#[derive(Serialize, Deserialize)]
struct Device {
    backing: Grant,
    number: u64,
}

impl Device {
    fn open(name: &str, minor: u32) -> io::Result<(Self, OwnedFd)> {
        let path = PathBuf::from("/dev").join(name);
        let fd = pinned(&path)?;
        let stat = fs::fstat(&fd)?;
        let number = fs::makedev(1, minor);
        if stat.st_uid != 0 || !Self::matches(stat, number) {
            return Err(io::Error::other(format!(
                "prepare device `{}` has an unexpected type, number or owner",
                path.display()
            )));
        }
        Ok((
            Self {
                backing: Grant::identity(path, stat),
                number,
            },
            fd,
        ))
    }

    fn matches(stat: Stat, number: u64) -> bool {
        FileType::from_raw_mode(stat.st_mode) == FileType::CharacterDevice && stat.st_rdev == number
    }
}

impl Grant {
    fn identity(path: PathBuf, stat: Stat) -> Self {
        Self {
            path,
            device: stat.st_dev,
            inode: stat.st_ino,
        }
    }

    fn pin(path: &Path, fd: &OwnedFd, directory: bool) -> io::Result<Self> {
        let stat = fs::fstat(fd)?;
        let ty = FileType::from_raw_mode(stat.st_mode);
        let expected = if directory {
            FileType::Directory
        } else {
            FileType::RegularFile
        };
        if stat.st_uid != rustix::process::geteuid().as_raw()
            || ty != expected
            || (!directory && stat.st_nlink != 1)
        {
            return Err(io::Error::other(
                "a prepare mount backing is not privately owned",
            ));
        }
        Ok(Self::identity(path.to_path_buf(), stat))
    }

    fn matches(&self, stat: Stat) -> bool {
        self.device == stat.st_dev && self.inode == stat.st_ino
    }
}

pub(super) fn launch(
    mut roots: Vec<Root>,
    payload: Command,
    cutoff: MonotonicDeadline,
    receipt: (PathBuf, (u64, u64), String),
    declared: &[PathBuf],
    producer: Option<String>,
) -> io::Result<ExitCode> {
    let started = now()?;
    let mut env: BTreeMap<_, _> = std::env::vars_os().collect();
    for (name, value) in payload.get_envs() {
        if let Some(value) = value {
            env.insert(name.to_owned(), value.to_owned());
        } else {
            env.remove(name);
        }
    }
    let mut setup = Setup {
        host_mount_namespace: namespace("/proc/self/ns/mnt")
            .map_err(|e| at("read host mount namespace", e))?,
        host_pid_namespace: namespace("/proc/self/ns/pid")
            .map_err(|e| at("read host PID namespace", e))?,
        writable: Vec::new(),
        devices: Vec::new(),
        excluded: ExcludedViews::identify()?,
        env: env.keys().cloned().collect(),
        started,
        cutoff,
    };
    let mut argv = namespace_prefix();
    let cwd = std::env::current_dir()?;
    let mut local_paths = declared.to_vec();
    local_paths.push(cwd.clone());
    local_paths.extend(roots.iter().map(|root| root.path().to_owned()));
    if let Some(path) = env.get(OsStr::new("PATH")) {
        local_paths.extend(std::env::split_paths(path));
    }
    let mut descriptors = setup.excluded.tools(&mut argv, declared, local_paths)?;
    argv.extend(
        [
            "--unshare-pid",
            "--proc",
            "/proc",
            "--remount-ro",
            "/proc",
            "--tmpfs",
            "/dev",
            "--dir",
            "/dev/shm",
        ]
        .map(OsString::from),
    );
    for &(name, minor) in DEVICES {
        let (device, fd) = Device::open(name, minor)?;
        argv.extend([
            "--dev-bind".into(),
            device.backing.path.as_os_str().into(),
            device.backing.path.as_os_str().into(),
        ]);
        setup.devices.push(device);
        descriptors.push(fd);
    }
    let producer = producer
        .map(|generation| query::Server::bind(&receipt.0, receipt.1, generation))
        .transpose()?;
    if let Some(producer) = &producer {
        let socket = rxio::fcntl_dupfd_cloexec(producer.socket(), 0)?;
        bind(&mut argv, &socket, Path::new(query::PATH), "--ro-bind-fd")?;
        descriptors.push(socket);
    }
    let helper = fs::open(
        "/proc/self/exe",
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| at("pin prepare helper", e.into()))?;
    bind(&mut argv, &helper, Path::new(HELPER), "--ro-bind-fd")
        .map_err(|e| at("bind prepare helper", e))?;
    descriptors.push(helper);
    roots.sort_by(|a, b| a.path().cmp(b.path()));
    roots.dedup_by(|a, b| a.path() == b.path());
    for root in roots {
        let (fd, _) = root.open().map_err(|e| at("pin writable mount", e))?;
        let path = root.path();
        if !clean_path(path) {
            return Err(io::Error::other(
                "a writable mount needs an exact absolute path",
            ));
        }
        setup.excluded.check_source(&fd)?;
        setup.excluded.check_path(path)?;
        if matches!(root, Root::CacheDirectory { .. } | Root::CacheFile { .. }) {
            let dest = pinned(path).map_err(|why| {
                io::Error::other(format!(
                    "the declared prepare cache mount point `{}` is unavailable: {why}",
                    path.display()
                ))
            })?;
            if FileType::from_raw_mode(fs::fstat(&dest)?.st_mode)
                != FileType::from_raw_mode(fs::fstat(&fd)?.st_mode)
            {
                return Err(io::Error::other(format!(
                    "the declared prepare cache mount point `{}` has the wrong type",
                    path.display()
                )));
            }
        }
        let grant = Grant::pin(path, &fd, root.is_directory())?;
        bind(&mut argv, &fd, path, "--bind-fd")?;
        setup.writable.push(grant);
        descriptors.push(fd);
    }
    argv.extend(["--remount-ro", "/dev", "--remount-ro", "/", "--chdir"].map(OsString::from));
    argv.push(cwd.into_os_string());
    argv.extend(["--", HELPER, PREPARE_EXEC].map(OsString::from));
    argv.push(serde_json::to_string(&setup)?.into());
    argv.push(payload.get_program().to_owned());
    argv.extend(payload.get_args().map(OsStr::to_owned));
    // Carried values stay inert until the final helper has verified the tree.
    // In particular, target loader variables never reach bwrap itself.
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).env_clear().envs(
        env.into_values()
            .enumerate()
            .map(|(i, value)| (carrier(i), value)),
    );
    if setup.writable.is_empty() {
        return Err(io::Error::other("the prepare has no writable mount"));
    }
    let status = supervise(&mut command, cutoff, producer.as_ref(), &descriptors);
    drop(producer);
    if let Some(detail) = status.as_ref().err().and_then(MountChanged::detail) {
        record_change(receipt, detail)?;
    }
    let payload = status?;
    if let Some(signal) = payload.signal() {
        let signal = nix::sys::signal::Signal::try_from(signal)?;
        nix::sys::signal::raise(signal)?;
        return Err(io::Error::other(
            "the prepare signal did not terminate the launcher",
        ));
    }
    Ok(ExitCode::from(shell_code(payload)))
}

fn record_change(
    (path, identity, name): (PathBuf, (u64, u64), String),
    detail: &str,
) -> io::Result<()> {
    let folder = notice_folder(&path, identity, &name)?;
    let file = fs::openat(
        folder,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?;
    writeln!(File::from(file), "{detail}")
}

pub(super) fn producer_query(generation: &str) -> io::Result<Option<String>> {
    query::request(generation)
}

pub(super) fn retire_producer_query(path: &Path, identity: (u64, u64)) -> io::Result<()> {
    query::retire(path, identity)
}

fn notice_folder(path: &Path, identity: (u64, u64), name: &str) -> io::Result<OwnedFd> {
    let folder = super::open_dir(path)?;
    let stat = fs::fstat(&folder)?;
    if (stat.st_dev, stat.st_ino) != identity
        || stat.st_uid != rustix::process::geteuid().as_raw()
        || stat.st_mode & 0o077 != 0
        || !matches!(
            Path::new(name).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        )
    {
        return Err(io::Error::other(
            "the prepare mount receipt directory changed",
        ));
    }
    Ok(folder)
}

fn supervise(
    command: &mut Command,
    cutoff: MonotonicDeadline,
    producer: Option<&query::Server>,
    binds: &[OwnedFd],
) -> io::Result<ExitStatus> {
    cutoff.time_left()?;
    let (parent, child_socket) = UnixStream::pair().map_err(|e| at("make prepare control", e))?;
    let mut child = command
        .stdin(Stdio::from(OwnedFd::from(child_socket)))
        .spawn()
        .map_err(|e| at("start prepare namespace", e))?;
    command.stdin(Stdio::null());
    let pidfd = pidfd_open(Pid::from_child(&child), PidfdFlags::empty())
        .map_err(|e| at("pin prepare supervisor", e.into()))?;
    let (status, payload) = std::thread::scope(|threads| {
        let observed = (|| {
            // bwrap got its mount pins. Any later host verifier starts without them.
            for fd in binds {
                rxio::fcntl_setfd(fd, FdFlags::CLOEXEC)?;
            }
            if let Some(producer) = producer {
                std::thread::Builder::new().spawn_scoped(threads, || {
                    if let Err(why) = producer.serve(&pidfd, cutoff) {
                        eprintln!("fast-gate prepare producer query: {why}");
                    }
                })?;
            }
            observe(&parent, cutoff, &pidfd)
        })();
        if observed.is_err() {
            let _ = pidfd_send_signal(&pidfd, Signal::KILL);
        }
        let status = child
            .wait()
            .map_err(|e| at("retire prepare supervisor", e))?;
        Ok::<_, io::Error>((status, observed?))
    })?;
    if status.code() != Some(shell_code(payload).into()) {
        return Err(io::Error::other(
            "the sandbox and payload exit statuses disagree",
        ));
    }
    Ok(payload)
}

fn observe(
    parent: &UnixStream,
    cutoff: MonotonicDeadline,
    pidfd: &OwnedFd,
) -> io::Result<ExitStatus> {
    let mut control = Control {
        stream: parent,
        cutoff,
    };
    let ([mountinfo], _, _) =
        receive_descriptors(&control).map_err(|e| at("receive mount stream", e))?;
    let mut mounts = MountWatch::open(mountinfo).map_err(|e| at("open mount watcher", e))?;
    control
        .write_all(&[CHECK])
        .map_err(|e| at("request mount check", e))?;
    expect(&mut control, CHECK).map_err(|e| at("await mount check", e))?;
    mounts
        .finish()
        .map_err(|e| at("confirm initial mount tree", e))?;
    control
        .write_all(&[EXECUTE])
        .map_err(|e| at("authorize prepare", e))?;
    mounts
        .until_exit(pidfd)
        .map_err(|e| at("watch prepare mounts", e))?;
    let mut receipt = [0; 4];
    control
        .read_exact(&mut receipt)
        .map_err(|e| at("read prepare exit status", e))?;
    Ok(ExitStatus::from_raw(i32::from_le_bytes(receipt)))
}

fn shell_code(status: ExitStatus) -> u8 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
        .try_into()
        .unwrap_or(3)
}

fn clean_path(path: &Path) -> bool {
    path.is_absolute()
        && path != Path::new("/")
        && path
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
}

fn bind(argv: &mut Vec<OsString>, fd: &OwnedFd, path: &Path, flag: &str) -> io::Result<()> {
    rxio::fcntl_setfd(fd, FdFlags::empty())?;
    argv.extend([
        flag.into(),
        fd.as_raw_fd().to_string().into(),
        path.as_os_str().into(),
    ]);
    Ok(())
}

pub(super) fn execute(args: &mut impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let setup: Setup = serde_json::from_str(&take_text(args)?)?;
    entry::clean_descriptors(Dir::new(File::open("/proc/self/fd")?)?)
        .map_err(|e| at("check prepare descriptors", e))?;
    verify_pipe_or_null(std::io::stdout(), OFlags::WRONLY)
        .map_err(|e| at("check prepare stdout", e))?;
    verify_pipe_or_null(std::io::stderr(), OFlags::WRONLY)
        .map_err(|e| at("check prepare stderr", e))?;
    let socket = authorize(&setup)?;
    super::super::super::enforce_namespace().map_err(|e| at("restrict prepare syscalls", e))?;
    eprintln!(
        "fast-gate prepare namespace setup: {} us",
        now()?.saturating_sub(setup.started).as_micros()
    );
    let program = args
        .next()
        .ok_or_else(|| io::Error::other("the prepare has no command"))?;
    let mut command = Command::new(program);
    command.args(args).env_clear();
    for (i, key) in setup.env.into_iter().enumerate() {
        let value = std::env::var_os(carrier(i))
            .ok_or_else(|| io::Error::other("a prepare environment value is missing"))?;
        command.env(key, value);
    }
    setup.cutoff.time_left()?;
    let status = command
        .status()
        .map_err(|e| at("exec prepare payload", e))?;
    let mut control = Control {
        stream: &socket,
        cutoff: setup.cutoff,
    };
    control.write_all(&status.into_raw().to_le_bytes())?;
    Ok(ExitCode::from(shell_code(status)))
}

fn expect(control: &mut Control<'_>, expected: u8) -> io::Result<()> {
    let mut reply = [0];
    control.read_exact(&mut reply)?;
    if reply != [expected] {
        return Err(io::Error::other("the prepare mount check did not complete"));
    }
    Ok(())
}

fn at(operation: &str, error: io::Error) -> io::Error {
    if MountChanged::is(&error) {
        error
    } else {
        io::Error::other(format!("{operation}: {error}"))
    }
}

fn authorize(setup: &Setup) -> io::Result<UnixStream> {
    let socket = UnixStream::from(
        rxio::fcntl_dupfd_cloexec(std::io::stdin(), 3)
            .map_err(|e| at("retain prepare control", e.into()))?,
    );
    let mut control = Control {
        stream: &socket,
        cutoff: setup.cutoff,
    };
    // Open in the trusted helper, before it has received permission to start
    // the payload. The launcher keeps this same namespace stream through exit.
    let info = File::open("/proc/self/mountinfo").map_err(|e| at("open prepare mountinfo", e))?;
    entry::report_descriptors(&control, &[info.as_fd()], [0; 32], [0; 32])
        .map_err(|e| at("report prepare mountinfo", e))?;
    expect(&mut control, CHECK).map_err(|e| at("wait for prepare mount watch", e))?;
    setup
        .verify()
        .map_err(|e| at("verify prepare mount tree", e))?;
    control
        .write_all(&[CHECK])
        .map_err(|e| at("return mount check", e))?;
    expect(&mut control, EXECUTE).map_err(|e| at("wait for prepare authorization", e))?;
    let input = File::open("/dev/null").map_err(|e| at("open prepare stdin", e))?;
    super::super::super::replace_stdin(input.as_fd())
        .map_err(|e| at("replace prepare stdin", e))?;
    verify_pipe_or_null(std::io::stdin(), OFlags::RDONLY)
        .map_err(|e| at("verify prepare stdin", e))?;
    Ok(socket)
}

impl Setup {
    fn verify(&self) -> io::Result<()> {
        let pid = namespace("/proc/self/ns/pid")?;
        if namespace("/proc/self/ns/mnt")? == self.host_mount_namespace
            || pid == self.host_pid_namespace
            || pid != namespace("/proc/1/ns/pid")?
        {
            return Err(io::Error::other(
                "prepare needs private mount and PID namespaces",
            ));
        }
        let status = std::fs::read_to_string("/proc/self/status")?;
        for key in ["CapEff:", "CapPrm:", "CapInh:"] {
            if status
                .lines()
                .find_map(|line| line.strip_prefix(key))
                .and_then(|value| u64::from_str_radix(value.trim(), 16).ok())
                != Some(0)
            {
                return Err(io::Error::other(
                    "the prepare retained namespace capabilities",
                ));
            }
        }
        let mounts = std::fs::read("/proc/self/mountinfo")?;
        self.excluded.check_mounts(&mounts)?;
        let allowed: BTreeSet<_> = self
            .writable
            .iter()
            .map(|grant| grant.path.as_path())
            .chain(
                self.devices
                    .iter()
                    .map(|device| device.backing.path.as_path()),
            )
            .collect();
        let mounted = writable_mounts(&mounts)?;
        if allowed != mounted.iter().map(PathBuf::as_path).collect() {
            return Err(io::Error::other(
                "the prepare mount tree has unexpected writable paths",
            ));
        }
        for grant in &self.writable {
            let fd = pinned(&grant.path)?;
            if !grant.matches(fs::fstat(&fd)?) {
                return Err(io::Error::other(
                    "a prepare mount did not bind its pinned backing",
                ));
            }
        }
        for device in &self.devices {
            let stat = fs::fstat(pinned(&device.backing.path)?)?;
            if !device.backing.matches(stat) || !Device::matches(stat, device.number) {
                return Err(io::Error::other(
                    "a prepare device did not bind its pinned backing",
                ));
            }
        }
        Ok(())
    }
}

fn pinned(path: &Path) -> io::Result<OwnedFd> {
    Ok(fs::openat2(
        fs::CWD,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?)
}

fn now() -> io::Result<std::time::Duration> {
    crate::deadline::MonotonicDeadline::after(std::time::Duration::ZERO)
        .map(crate::deadline::MonotonicDeadline::stamp)
        .ok_or_else(|| io::Error::other("the prepare clock was unavailable"))
}

fn namespace(path: &str) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(path)?.ino())
}

fn carrier(index: usize) -> String {
    format!("FASTGATE_PREPARE_VALUE_{index}")
}

fn writable_mounts(bytes: &[u8]) -> io::Result<BTreeSet<PathBuf>> {
    let mut writable = BTreeSet::new();
    let mut root = false;
    for line in bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let fields: Vec<_> = line.split(|byte| *byte == b' ').collect();
        let sep = fields
            .iter()
            .position(|field| *field == b"-")
            .filter(|sep| *sep >= 6)
            .ok_or_else(|| io::Error::other("the prepare mount table was malformed"))?;
        let path = mount_path(fields[4])?;
        if fields[6..sep].iter().any(|tag| tag.starts_with(b"shared:")) {
            return Err(io::Error::other("the prepare can propagate mounts outside"));
        }
        if fields.get(sep + 1).copied() == Some(b"proc") && path != Path::new("/proc") {
            return Err(io::Error::other(
                "the prepare mount tree has an alternate proc view",
            ));
        }
        let mode = fields[5].split(|byte| *byte == b',').next();
        match mode {
            Some(b"ro") => root |= path == Path::new("/"),
            Some(b"rw") => {
                if visible_mount(fields[0], &path)? {
                    writable.insert(path);
                }
            }
            _ => return Err(io::Error::other("the prepare mount mode was unavailable")),
        }
    }
    if !root {
        return Err(io::Error::other("the prepare lacks a readonly root mount"));
    }
    Ok(writable)
}

// A recursive bind can leave covered mounts in mountinfo. For example, the
// new private proc mount covers the old host binfmt_misc submount. Only the
// mount reached by a fresh lookup can be used by the descriptor-clean payload.
fn visible_mount(id: &[u8], path: &Path) -> io::Result<bool> {
    let id: u64 = std::str::from_utf8(id)
        .ok()
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| io::Error::other("a prepare mount has no identifier"))?;
    match fs::statx(fs::CWD, path, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::MNT_ID) {
        Ok(stat) if StatxFlags::from_bits_retain(stat.stx_mask).contains(StatxFlags::MNT_ID) => {
            Ok(stat.stx_mnt_id == id)
        }
        Err(rxio::Errno::NOENT) => Ok(false),
        _ => Err(io::Error::other("a prepare mount could not be located")),
    }
}

fn mount_path(mut bytes: &[u8]) -> io::Result<PathBuf> {
    let mut name = Vec::with_capacity(bytes.len());
    while let Some((&byte, rest)) = bytes.split_first() {
        bytes = rest;
        if byte == b'\\' {
            let code = bytes
                .get(..3)
                .ok_or_else(|| io::Error::other("an invalid mount path escape"))?;
            name.push(match code {
                b"040" => b' ',
                b"011" => b'\t',
                b"012" => b'\n',
                b"134" => b'\\',
                _ => return Err(io::Error::other("an invalid mount path escape")),
            });
            bytes = &bytes[3..];
        } else {
            name.push(byte);
        }
    }
    Ok(OsString::from_vec(name).into())
}
