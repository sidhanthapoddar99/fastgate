//! Runs the commands of a service, inside the group of processes that one borrower or start owns.
use super::{
    ResourceFault, ResourceGrant, Server,
    fault::{self, Output, Result},
};
use crate::process::redact::Redactor;
use fastgate_base::fs::claimed::Claimed;
use fastgate_exec::process::capture::{ObservedExit, Retired, Session};
use fastgate_workspace::config::keys::resource::ResourceCommand;
use std::sync::Arc;
use std::{cell::RefCell, path::Path, time::Instant};

pub(super) struct Worker<'a> {
    pub(super) name: &'a str,
    pub(super) root: &'a Path,
    pub(super) dir: &'a Claimed,
    pub(super) grant: &'a dyn ResourceGrant,
    pub(super) capture: &'a Arc<Session>,
    pub(super) held: &'a mut Vec<fastgate_resources::Entry>,
    pub(super) published: &'a RefCell<Redactor>,
    pub(super) uncertain: &'a Arc<std::sync::atomic::AtomicBool>,
    pub(super) servers: &'a mut Vec<Server>,
    pub(super) until: Instant,
    pub(super) server_until: Instant,
    pub(super) cancelled: Option<&'a std::sync::atomic::AtomicBool>,
}

/// Starts the name of each file that takes values from a command.
pub(super) const OUTPUT: &str = "output-";

impl Worker<'_> {
    pub(super) fn interrupted(&self) -> bool {
        self.cancelled
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
            || self.grant.cancelled()
    }

    /// The time left, while nothing asks this worker to stop.
    pub(super) fn remaining(&self) -> Result<std::time::Duration> {
        self.served()?;
        let left = self
            .until
            .checked_duration_since(Instant::now())
            .ok_or("resource deadline expired")?;
        if self.interrupted() || self.servers.iter().any(Server::ended) {
            return Err("resource startup interrupted".into());
        }
        Ok(left)
    }

    /// A server that ended is why the command that waits for it failed. The deadline ends every
    /// server, so past it none of them is the reason.
    fn served(&self) -> Result<()> {
        match self.servers.iter().find(|server| server.ended()) {
            Some(server) if Instant::now() < self.until => Err(server.fault(Some(self.grant))),
            _ => Ok(()),
        }
    }

    /// Gives the kill for memory that a command reports although it passed. Only the end of a copy
    /// asks: a server that lost a process and went on may have served its test wrongly.
    pub(super) fn execute(
        &self,
        cmd: &ResourceCommand,
        child: &std::process::Command,
        check: fastgate_exec::process::capture::WorkCheck<'_>,
    ) -> Result<Option<ResourceFault>> {
        let (output, sink) = Output::within(self.dir.path())?;
        let mut over = |_| {
            self.interrupted()
                || Instant::now() >= self.until
                || self.servers.iter().any(Server::ended)
        };
        let out = crate::process::quiet::command(|| {
            let left = self.remaining()?;
            let run = &self.capture;
            Ok::<_, ResourceFault>(run.run_redirected_observed(child, left, sink, check, &mut over))
        })?;
        if out.retired != Retired::Proved {
            self.uncertain
                .store(true, std::sync::atomic::Ordering::Release);
            let what = "resource command retirement could not be confirmed";
            return Err(fault::unproved(what, out.exit).into());
        }
        if !matches!(out.exit, Ok(ObservedExit::Exited(Some(0)))) {
            self.served()?;
            let said = fault::kill(
                self.name,
                child,
                output.last(&fault::secrets(child)),
                Some(self.grant),
            )?;
            let why = format!("resource command failed at {}", cmd.run.source);
            return Err(ResourceFault::new(why, said));
        }
        if output.is_empty() {
            return Ok(None);
        }
        Ok(fault::kill(
            self.name,
            child,
            output.last(&fault::secrets(child)),
            Some(self.grant),
        )
        .err())
    }

    /// Hides from now on the secrets among `bytes`, which a command wrote for later steps and the
    /// test. A stop that runs after this process learns only that `entry` has one.
    pub(super) fn publishing(
        &self,
        bytes: &[u8],
        entry: Option<&fastgate_resources::Entry>,
    ) -> Result<()> {
        let text = String::from_utf8_lossy(bytes);
        let values: Vec<_> = text
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect();
        if fastgate_base::secret::values(values.iter().copied()).is_empty() {
            return Ok(());
        }
        let known = self.published.take();
        self.published.replace(known.with_vars(values));
        if let Some(entry) = entry {
            super::cleanup::published_secret(self.grant.home(), entry)?;
        }
        Ok(())
    }
}

pub(super) fn port() -> std::result::Result<String, String> {
    Ok(std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|s| s.local_addr())
        .map_err(|_| "cannot allocate a loopback port")?
        .port()
        .to_string())
}
