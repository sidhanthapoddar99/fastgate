//! Memory fault injection for the isolated trace decoder's integration fixtures.

use rustix::fs::{self, Mode, OFlags};
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const SETTING: &str = "FG_TEST_RUST_TRACE_PARSER_MEMORY";
const RUNTIME: &str = "FG_TEST_RUNTIME";
const MARKER: &str = "trace-parser-memory";
const MIB: usize = 1 << 20;

pub(super) fn configure(command: &mut Command, producer: bool) {
    if !producer
        && let Ok(mode) = std::env::var(SETTING)
        && matches!(mode.as_str(), "case-fit" | "case-over-cap")
        && let Some(runtime) = std::env::var_os(RUNTIME)
    {
        command.env(SETTING, mode).env(RUNTIME, runtime);
    }
}

pub(super) struct Reservation(Vec<Vec<u8>>);

impl Drop for Reservation {
    fn drop(&mut self) {
        std::hint::black_box(&self.0);
    }
}

pub(super) fn reserve() -> io::Result<Reservation> {
    let Ok(mode) = std::env::var(SETTING) else {
        return Ok(Reservation(Vec::new()));
    };
    let mut marker = open_marker()?;
    let group = recorder()?;
    let limit = std::fs::read_to_string(group.join("memory.max"))?
        .trim()
        .parse::<usize>()
        .map_err(io::Error::other)?;
    match mode.as_str() {
        "case-fit" if (256 * MIB..=2048 * MIB).contains(&limit) => {
            let memory = fill_near_cap(&group, limit)?;
            let total: usize = memory.0.iter().map(Vec::len).sum();
            writeln!(marker, "case-fit {} {total}", group.display())?;
            Ok(memory)
        }
        "case-over-cap" if (1..=2048 * MIB).contains(&limit) => {
            writeln!(marker, "case-over-cap {} {limit}", group.display())?;
            let _memory = Reservation(vec![allocate(limit + MIB)]);
            Err(io::Error::other("the fixture parser exceeded its cap"))
        }
        _ => Err(io::Error::other("the fixture parser cannot use this cap")),
    }
}

fn fill_near_cap(group: &Path, limit: usize) -> io::Result<Reservation> {
    let goal = limit - 40 * MIB;
    let mut current = usage(group)?;
    if goal.saturating_sub(current) < 64 * MIB {
        return Err(io::Error::other(
            "existing recorder memory leaves too little room for the fixture",
        ));
    }
    let mut memory = Reservation(Vec::new());
    let mut left = limit;
    while current < goal {
        let bytes = (goal - current).min(8 * MIB);
        left = left
            .checked_sub(bytes)
            .ok_or_else(|| io::Error::other("fixture recorder memory could not reach its goal"))?;
        memory.0.push(allocate(bytes));
        current = usage(group)?;
    }
    Ok(memory)
}

fn usage(group: &Path) -> io::Result<usize> {
    std::fs::read_to_string(group.join("memory.current"))?
        .trim()
        .parse()
        .map_err(io::Error::other)
}

fn allocate(bytes: usize) -> Vec<u8> {
    let memory = vec![0xa5; bytes];
    std::hint::black_box(&memory);
    memory
}

fn recorder() -> io::Result<PathBuf> {
    let membership = std::fs::read_to_string("/proc/self/cgroup")?;
    let relative = membership
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .map(Path::new)
        .filter(|path| path.ends_with("rust-recorder"))
        .filter(|path| {
            path.components()
                .all(|part| matches!(part, Component::Normal(_)))
        })
        .ok_or_else(|| io::Error::other("the fixture parser is outside its recorder cgroup"))?;
    Ok(Path::new("/sys/fs/cgroup").join(relative))
}

fn open_marker() -> io::Result<File> {
    let runtime = std::env::var_os(RUNTIME)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.starts_with("/dev/shm"))
        .filter(|path| !path.components().any(|part| part == Component::ParentDir))
        .ok_or_else(|| io::Error::other("the fixture parser has no tmpfs runtime"))?;
    let private = OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let dir = fs::open(
        runtime,
        private | OFlags::PATH | OFlags::DIRECTORY,
        Mode::empty(),
    )?;
    let meta = fs::fstat(&dir)?;
    let uid = rustix::process::geteuid().as_raw();
    if meta.st_uid != uid
        || meta.st_mode & 0o777 != 0o700
        || fs::fstatfs(&dir)?.f_type != 0x0102_1994
    {
        return Err(io::Error::other(
            "the fixture parser runtime is not private",
        ));
    }
    let marker = File::from(fs::openat(
        &dir,
        MARKER,
        private | OFlags::WRONLY | OFlags::APPEND | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    let meta = marker.metadata()?;
    if !meta.is_file() || meta.uid() != uid || meta.nlink() != 1 || meta.mode() & 0o777 != 0o600 {
        return Err(io::Error::other("the fixture parser marker is not private"));
    }
    Ok(marker)
}
