//! The optional service records its CPU and foreground yield, and observes cross-worktree hits.
//! A hit may send a notice after credit without opening any file for writing.

mod snapshot;
mod socket;

use fastgate_home::{Home, ProjectId};
use fastgate_queue::RunId;
use serde::{Deserialize, Serialize};
use snapshot::Publisher;
use std::{
    io,
    num::NonZeroU64,
    os::fd::OwnedFd,
    path::Path,
    time::{Duration, Instant},
};

const ORIGIN: &str = "pregate-";
const CROSS_CHECKOUT: &str = "cross-checkout:";
const FILE: &str = "pregate-insights-v1.json";
const CROSS_CHECKOUT_FILE: &str = "cross-checkout-insights-v1.json";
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

pub(crate) use snapshot::Saved;

/// The one live receiver for a home. Its socket is unlinked automatically when the service ends.
pub struct Telemetry {
    socket: OwnedFd,
    pregate: Publisher<Metrics>,
    cross_checkout: Option<Publisher<u64>>,
    last_flush: Option<Instant>,
}

impl Telemetry {
    pub fn bind(home: &Home) -> io::Result<Self> {
        let socket = socket::listen(home.root())?;
        Ok(Self {
            socket,
            pregate: Publisher::open(home, FILE)?,
            cross_checkout: Publisher::open(home, CROSS_CHECKOUT_FILE).ok(),
            last_flush: None,
        })
    }

    /// Record any speculative job that started, including an interrupted job. A missing cgroup
    /// measurement is distinct from a measured zero.
    pub fn record_run(&mut self, project: &ProjectId, cpu_usec: Option<u64>) {
        if let Some(row) = self.pregate.row(project) {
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
        let pregate = self.pregate.write();
        let cross_checkout = self
            .cross_checkout
            .as_mut()
            .is_some_and(|credits| credits.write().unwrap_or_default());
        if pregate? || cross_checkout {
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
            match decode(&packet[..len]) {
                Some((project, Notice::Pregate)) => {
                    if let Some(row) = self.pregate.row(&project) {
                        row.foreground_hits = row.foreground_hits.saturating_add(1);
                    }
                }
                Some((project, Notice::CrossCheckout(count))) => {
                    if let Some(row) = self
                        .cross_checkout
                        .as_mut()
                        .and_then(|credits| credits.row(&project))
                    {
                        *row = row.saturating_add(count.get());
                    }
                }
                None => {}
            }
        }
        Ok(())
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

/// Send this invocation's credits from other worktrees to the optional Insights receiver.
/// The caller supplies its count after validation. A zero count does no work.
pub fn notify_cross_checkout(home: &Home, project: &ProjectId, count: usize) {
    if count != 0 {
        let packet = format!("{project}\0{CROSS_CHECKOUT}{count}");
        let _ = socket::send(home.root(), packet.as_bytes());
    }
}

fn speculative(producer: &str) -> bool {
    producer.starts_with(ORIGIN) && RunId::new(producer).is_ok() && producer.len() > ORIGIN.len()
}

enum Notice {
    Pregate,
    CrossCheckout(NonZeroU64),
}

fn decode(packet: &[u8]) -> Option<(ProjectId, Notice)> {
    let (project, payload) = std::str::from_utf8(packet).ok()?.split_once('\0')?;
    let notice = if speculative(payload) {
        Notice::Pregate
    } else {
        let count = payload.strip_prefix(CROSS_CHECKOUT)?;
        if !count.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Notice::CrossCheckout(count.parse().ok()?)
    };
    Some((ProjectId::explicit(project).ok()?, notice))
}

pub(crate) fn read(home: &Path) -> io::Result<Saved<Metrics>> {
    snapshot::read(home, FILE)
}

pub(crate) fn read_cross_checkout(home: &Path) -> io::Result<Saved<u64>> {
    snapshot::read(home, CROSS_CHECKOUT_FILE)
}

#[cfg(test)]
mod tests;
