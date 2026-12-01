use super::{cargo_config, compiler_override};
use fast_gate_process::process::capture::{ByteBudget, capture_case};
use fast_gate_queue::builds::seed::Sources;
use rustc_stable_hash::StableSipHasher128;
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{self, Read};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const LOCK_LIMIT: u64 = 8 << 20;

pub(super) struct Compiler {
    pub fingerprint: u64,
    pub replace_archives: bool,
}

pub(super) fn compiler_overridden(environment: &BTreeMap<String, String>) -> bool {
    environment.keys().any(|name| compiler_override(name))
        || std::env::vars_os().any(|(name, _)| {
            name.to_str().is_some_and(|name| {
                compiler_override(name) && cargo_config::env(environment, name).is_some()
            })
        })
}

pub(super) fn compiler(cwd: &Path, environment: &BTreeMap<String, String>) -> Option<Compiler> {
    let cargo = tool_version(cwd, environment, "cargo", "--version")?;
    if !cargo.starts_with("cargo 1.100.") {
        return None;
    }
    let rustc = tool_version(cwd, environment, "rustc", "-vV")?;
    let mut hasher = StableSipHasher128::new();
    rustc.hash(&mut hasher);
    // These archive writers create a new file in a temporary directory, then rename it
    // over the destination. Other compilers or ELF linkers may write in place.
    let replace_archives = rustc.lines().any(|line| {
        matches!(
            line,
            "commit-hash: 20ddd01716a87c0fcf06ae4752d85a4abc15bcdf"
                | "commit-hash: 0ef1bc386059596dada8fb65b50425aab2ea637a"
        )
    });
    Some(Compiler {
        fingerprint: Hasher::finish(&hasher),
        replace_archives,
    })
}

fn tool_version(
    cwd: &Path,
    environment: &BTreeMap<String, String>,
    tool: &str,
    arg: &str,
) -> Option<String> {
    let action = Duration::from_secs(2);
    let mut command = Command::new(tool);
    command.current_dir(cwd).envs(environment).arg(arg);
    let result = capture_case(
        command,
        Instant::now() + action,
        Duration::from_millis(100),
        ByteBudget::new(16 * 1024),
    )
    .ok()?;
    if result.leaked || !result.status.success() {
        return None;
    }
    String::from_utf8(result.stdout).ok()
}

pub(super) fn lockfile(workspace: &Path) -> io::Result<Vec<u8>> {
    let path = workspace.join("Cargo.lock");
    let fd = fs::openat2(
        fs::CWD,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?;
    let file = File::from(fd);
    let stat = file.metadata()?;
    if !stat.is_file() || stat.len() > LOCK_LIMIT {
        return Err(io::Error::other("invalid Cargo.lock file"));
    }
    let mut result = Vec::new();
    file.take(LOCK_LIMIT + 1).read_to_end(&mut result)?;
    if result.len() as u64 != stat.len() {
        return Err(io::Error::other("Cargo.lock changed while reading"));
    }
    Ok(result)
}

pub(super) fn packages(lock: &[u8]) -> Option<BTreeMap<String, Sources>> {
    let document: toml::Table = toml::from_str(std::str::from_utf8(lock).ok()?).ok()?;
    let mut local = BTreeSet::new();
    let mut external = BTreeMap::<String, Sources>::new();
    for package in document.get("package")?.as_array()? {
        let name = package.get("name")?.as_str()?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return None;
        }
        let Some(source) = package.get("source") else {
            local.insert(name);
            continue;
        };
        let source = source.as_str()?;
        let sources = external.entry(name.to_owned()).or_default();
        sources.registry |= source.starts_with("registry+") || source.starts_with("sparse+");
        sources.git |= source.starts_with("git+");
    }
    external.retain(|name, sources| {
        (sources.registry || sources.git) && !local.contains(name.as_str())
    });
    (!external.is_empty()).then_some(external)
}
