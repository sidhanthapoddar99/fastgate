//! The optional service records its CPU and foreground hit yield. A cache hit may send a notice
//! after credit without opening any file for writing.

mod socket;

use fastgate_home::{Area, Home, ProjectId, atomic, regular};
use fastgate_queue::RunId;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const ORIGIN: &str = "pregate-";
const FILE: &str = "pregate-insights-v1.json";
const MAX_PROJECTS: usize = 256;
const MAX_BYTES: usize = 64 << 10;
const MAX_PACKET: usize = 2 * fastgate_home::MAX_PROJECT_ID_LEN + 1;
const PACKETS_PER_TICK: usize = 64;
const FLUSH_EVERY: Duration = Duration::from_secs(30);

/// Cumulative observations for a project. A run whose CPU could not be measured is counted
/// separately, so the measured CPU can be shown as a floor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metrics {
    pub runs: u64,
    pub cpu_usec: u64,
    pub unmeasured_runs: u64,
    pub foreground_hits: u64,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Saved {
    pub(crate) read_at_ms: u64,
    pub(crate) projects: BTreeMap<String, Metrics>,
}

/// The one live receiver for a home. Its socket is unlinked automatically when the service ends.
pub struct Telemetry {
    socket: OwnedFd,
    path: PathBuf,
    saved: Saved,
    dirty: bool,
    last_flush: Option<Instant>,
}

impl Telemetry {
    pub fn bind(home: &Home) -> io::Result<Self> {
        let socket = socket::listen(home.root())?;
        let saved = read(home.root())?;
        Ok(Self {
            socket,
            path: home.path(Area::Queue).join(FILE),
            saved,
            dirty: false,
            last_flush: None,
        })
    }

    /// Record any speculative job that started, including an interrupted job. A missing cgroup
    /// measurement is distinct from a measured zero.
    pub fn record_run(&mut self, project: &ProjectId, cpu_usec: Option<u64>) {
        if let Some(row) = self.row(project) {
            row.runs = row.runs.saturating_add(1);
            if let Some(cpu) = cpu_usec {
                row.cpu_usec = row.cpu_usec.saturating_add(cpu);
            } else {
                row.unmeasured_runs = row.unmeasured_runs.saturating_add(1);
            }
        }
    }

    /// Drain a bounded number of notices and publish a changed snapshot at most once per period.
    pub fn tick(&mut self) -> io::Result<()> {
        self.drain()?;
        if self
            .last_flush
            .is_none_or(|last| last.elapsed() >= FLUSH_EVERY)
        {
            self.write()?;
        }
        Ok(())
    }

    /// Publish the last observations on orderly service shutdown.
    pub fn flush(&mut self) -> io::Result<()> {
        self.drain()?;
        self.write()
    }

    fn write(&mut self) -> io::Result<()> {
        if self.dirty {
            self.saved.read_at_ms = crate::now_ms();
            let bytes = serde_json::to_vec(&self.saved)?;
            let _ = atomic::write(&self.path, &bytes).map_err(|d| io::Error::other(d.cause))?;
            self.dirty = false;
            self.last_flush = Some(Instant::now());
        }
        Ok(())
    }

    fn drain(&mut self) -> io::Result<()> {
        let mut packet = [0; MAX_PACKET];
        for _ in 0..PACKETS_PER_TICK {
            let len = match socket::receive(&self.socket, &mut packet)? {
                socket::Read::Empty => break,
                socket::Read::Ignored => continue,
                socket::Read::Bytes(len) => len,
            };
            if let Some(project) = decode(&packet[..len])
                && let Some(row) = self.row(&project)
            {
                row.foreground_hits = row.foreground_hits.saturating_add(1);
            }
        }
        Ok(())
    }

    fn row(&mut self, project: &ProjectId) -> Option<&mut Metrics> {
        let name = project.as_str();
        if self.saved.projects.len() == MAX_PROJECTS && !self.saved.projects.contains_key(name) {
            return None;
        }
        self.dirty = true;
        Some(self.saved.projects.entry(name.to_owned()).or_default())
    }
}

/// The producer's signed pass-record name. The caller supplies a service-generated run ID.
pub fn origin(run: &RunId) -> String {
    format!("{ORIGIN}{run}")
}

/// Send a best-effort notice for a pass after full foreground validation. An absent service or
/// a full socket does not delay the caller, and an ordinary pass does not open a socket.
pub fn notify_hit(home: &Home, project: &ProjectId, producer: &str) {
    if speculative(producer) {
        let packet = format!("{project}\0{producer}");
        let _ = socket::send(home.root(), packet.as_bytes());
    }
}

fn speculative(producer: &str) -> bool {
    producer.starts_with(ORIGIN) && RunId::new(producer).is_ok() && producer.len() > ORIGIN.len()
}

fn decode(packet: &[u8]) -> Option<ProjectId> {
    let (project, producer) = std::str::from_utf8(packet).ok()?.split_once('\0')?;
    speculative(producer)
        .then(|| ProjectId::explicit(project).ok())
        .flatten()
}

pub(crate) fn read(home: &Path) -> io::Result<Saved> {
    let dir = Area::Queue.path(home);
    match fs::symlink_metadata(&dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::other(
                "the pregate insights folder is not a directory",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error),
    }
    let bytes = regular::read(&dir.join(FILE), MAX_BYTES).map_err(|_| {
        io::Error::other("the pregate insights snapshot is not a bounded regular file")
    })?;
    let Some(bytes) = bytes else {
        return Ok(Saved::default());
    };
    let saved: Saved = serde_json::from_slice(&bytes)?;
    if saved.projects.len() > MAX_PROJECTS
        || saved
            .projects
            .keys()
            .any(|project| ProjectId::explicit(project).is_err())
    {
        return Err(io::Error::other(
            "the pregate insights snapshot has invalid projects",
        ));
    }
    Ok(saved)
}

#[cfg(test)]
mod tests;
