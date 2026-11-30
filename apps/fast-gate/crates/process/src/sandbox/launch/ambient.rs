//! Versioned facts a native launch can observe and bind independently of its live clock.

pub(super) mod auxv;
mod cpus;

use super::environment::Variables;
use super::inherited::Inherited;
use rustix::{
    fs as unix,
    process::Pid,
    system::{sysinfo, uname},
    thread::sched_getaffinity,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Component, Path},
};

const FORMAT: u32 = 4;
const CGROUP: &str = "/sys/fs/cgroup";

/// A projected hostname plus the observed machine facts and exact declared locale settings.
/// This binds the helper's libc image. A different payload runtime still needs its own grant.
#[derive(Clone)]
pub struct DeclaredFacts {
    class: [u8; 32],
    execution: [u8; 32],
    hostname: String,
    timezone: OsString,
    locale: OsString,
    inherited: Inherited,
    auxv: [u8; 32],
}

impl DeclaredFacts {
    pub fn capture(
        hostname: &str,
        environment: &Variables,
        planned_memory: Option<u64>,
    ) -> io::Result<Self> {
        Self::capture_for(
            hostname,
            environment,
            planned_memory,
            rustix::thread::gettid(),
        )
    }

    pub fn capture_for(
        hostname: &str,
        environment: &Variables,
        planned_memory: Option<u64>,
        owner: Pid,
    ) -> io::Result<Self> {
        if hostname.is_empty()
            || hostname.len() > 64
            || !hostname
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'))
        {
            return Err(invalid("the declared hostname is invalid"));
        }
        let class = machine_class(hostname.as_bytes(), owner)?;
        Ok(Self {
            class,
            execution: execution_digest(&class, planned_memory)?,
            hostname: hostname.to_owned(),
            timezone: declared(environment, "TZ")?,
            locale: declared(environment, "LC_ALL")?,
            inherited: Inherited::capture_for(owner)?,
            auxv: auxv::bound(owner)?,
        })
    }

    pub fn digest(&self) -> [u8; 32] {
        let mut digest = start_digest();
        field(&mut digest, &self.class);
        field(&mut digest, self.timezone.as_encoded_bytes());
        field(&mut digest, self.locale.as_encoded_bytes());
        let inherited =
            serde_json::to_vec(&self.inherited).expect("the native launch facts serialize");
        field(&mut digest, &inherited);
        digest.finalize().into()
    }

    /// Refresh the same prelaunch facts before crediting a hit.
    pub fn recheck(&self) -> io::Result<()> {
        self.recheck_for(rustix::thread::gettid())
    }

    pub fn recheck_for(&self, owner: Pid) -> io::Result<()> {
        if machine_class(self.hostname.as_bytes(), owner)? != self.class
            || Inherited::capture_for(owner)? != self.inherited
        {
            return Err(invalid("the declared native machine facts changed"));
        }
        Ok(())
    }

    pub(super) fn verify_env(&self, environment: &Variables) -> io::Result<()> {
        if environment.get(OsStr::new("TZ")) != Some(&self.timezone)
            || environment.get(OsStr::new("LC_ALL")) != Some(&self.locale)
        {
            return Err(invalid("the declared timezone or locale changed"));
        }
        Ok(())
    }

    pub(super) fn auxv(&self) -> [u8; 32] {
        self.auxv
    }

    pub(super) fn machine(&self) -> [u8; 32] {
        self.execution
    }

    pub(super) fn hostname(&self) -> &str {
        &self.hostname
    }
}

fn declared(environment: &Variables, name: &str) -> io::Result<OsString> {
    environment
        .get(OsStr::new(name))
        .filter(|value| !value.is_empty())
        .cloned()
        .ok_or_else(|| invalid("timezone and locale must be explicit"))
}

pub(super) fn current_machine() -> io::Result<[u8; 32]> {
    let class = machine_class(uname().nodename().to_bytes(), rustix::thread::gettid())?;
    execution_digest(&class, None)
}

fn machine_class(hostname: &[u8], owner: Pid) -> io::Result<[u8; 32]> {
    let mut digest = start_digest();
    let kernel = uname();
    for value in [
        kernel.sysname(),
        kernel.release(),
        kernel.version(),
        kernel.machine(),
        kernel.domainname(),
    ] {
        field(&mut digest, value.to_bytes());
    }
    field(&mut digest, hostname);
    let affinity = sched_getaffinity(Some(owner))?;
    cpus::bind(&mut digest, &affinity)?;
    field(&mut digest, &auxv::bound(owner)?);
    let memory = sysinfo();
    let total_bytes = u128::from(memory.totalram) * u128::from(memory.mem_unit);
    field(&mut digest, &total_bytes.to_le_bytes());
    field(&mut digest, &libc_image()?);
    Ok(digest.finalize().into())
}

fn execution_digest(class: &[u8; 32], planned_memory: Option<u64>) -> io::Result<[u8; 32]> {
    let mut digest = start_digest();
    field(&mut digest, b"launch proof");
    field(&mut digest, class);
    match memory_limit()?.into_iter().chain(planned_memory).min() {
        Some(bytes) => field(&mut digest, &bytes.to_le_bytes()),
        None => field(&mut digest, b"unlimited"),
    }
    Ok(digest.finalize().into())
}

fn memory_limit() -> io::Result<Option<u64>> {
    let root = Path::new(CGROUP);
    if unix::statfs(root)?.f_type != 0x6367_7270 {
        return Err(invalid("the cgroup v2 mount could not be identified"));
    }
    let membership = fs::read_to_string("/proc/self/cgroup")?;
    let relative = membership
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .ok_or_else(|| invalid("the process's cgroup could not be identified"))?;
    let relative = Path::new(relative);
    if !relative
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(invalid("the process's cgroup path is invalid"));
    }
    let mut cap = None;
    for group in relative.ancestors() {
        match fs::read_to_string(root.join(group).join("memory.max")) {
            Ok(text) if text.trim() != "max" => {
                let limit = text
                    .trim()
                    .parse::<u64>()
                    .map_err(|_| invalid("invalid cgroup memory limit"))?;
                cap = Some(cap.map_or(limit, |old: u64| old.min(limit)));
            }
            Err(why) if why.kind() != io::ErrorKind::NotFound => return Err(why),
            _ => {}
        }
    }
    Ok(cap)
}

fn libc_image() -> io::Result<[u8; 32]> {
    let maps = fs::read_to_string("/proc/self/maps")?;
    let line = maps
        .lines()
        .find(|line| line.ends_with("/libc.so.6"))
        .ok_or_else(|| invalid("the helper's mapped libc is unknown"))?;
    let fields: Vec<_> = line.split_ascii_whitespace().collect();
    let [_, _, _, device, inode, path] = fields.as_slice() else {
        return Err(invalid("the helper's mapped libc could not be parsed"));
    };
    let (major, minor) = device
        .split_once(':')
        .ok_or_else(|| invalid("invalid libc device"))?;
    let number = |text| u32::from_str_radix(text, 16).map_err(|_| invalid("invalid libc device"));
    let device = unix::makedev(number(major)?, number(minor)?);
    let inode = inode
        .parse::<u64>()
        .map_err(|_| invalid("invalid libc inode"))?;
    if !Path::new(path).starts_with("/usr/lib") {
        return Err(invalid(
            "the helper's libc is outside its approved runtime location",
        ));
    }
    let file = File::from(unix::openat2(
        unix::CWD,
        *path,
        unix::OFlags::RDONLY | unix::OFlags::CLOEXEC,
        unix::Mode::empty(),
        unix::ResolveFlags::NO_SYMLINKS,
    )?);
    let stat = file.metadata()?;
    if !stat.is_file()
        || stat.dev() != device
        || stat.ino() != inode
        || stat.len() > 64 * 1024 * 1024
    {
        return Err(invalid("the mapped libc does not match its approved image"));
    }
    let mut bytes = Vec::new();
    (&file).take(stat.len() + 1).read_to_end(&mut bytes)?;
    let checked = file.metadata()?;
    if bytes.len() as u64 != stat.len()
        || (
            stat.ctime(),
            stat.ctime_nsec(),
            stat.mtime(),
            stat.mtime_nsec(),
        ) != (
            checked.ctime(),
            checked.ctime_nsec(),
            checked.mtime(),
            checked.mtime_nsec(),
        )
    {
        return Err(invalid("the mapped libc changed while being read"));
    }
    Ok(Sha256::digest(bytes).into())
}

fn start_digest() -> Sha256 {
    Sha256::new()
        .chain_update(b"fast-gate native machine inputs")
        .chain_update(FORMAT.to_le_bytes())
}

fn field(digest: &mut Sha256, bytes: &[u8]) {
    digest.update((bytes.len() as u64).to_le_bytes());
    digest.update(bytes);
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
