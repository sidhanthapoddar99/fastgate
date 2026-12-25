use super::{
    ResourceFault, ResourceGrant, Server,
    copies::Copies,
    fault::{self, Output, Result},
};
use crate::machine::WorkCheck;
use crate::process::redact::Redactor;
use crate::resource_command::{command, environment, identity, program};
use fastgate_base::fs::claimed::Claimed;
use fastgate_exec::process::capture::{ObservedExit, Retired, Session};
use fastgate_workspace::config::keys::resource::{Bindings, ResourceCommand, ResourceDef};
use std::sync::Arc;
use std::{cell::RefCell, collections::BTreeMap, path::Path, time::Instant};

pub(super) struct Worker<'a> {
    pub(super) name: &'a str,
    pub(super) root: &'a Path,
    pub(super) file: &'a Path,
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
    pub(super) fn start(
        &mut self,
        intent: Option<super::cleanup::Intent<'_>>,
        spec: &ResourceDef,
        verified: Option<&str>,
        copies: &mut Copies<'_>,
        check: WorkCheck,
    ) -> Result<Option<String>> {
        self.remaining()?;
        let mut env = environment();
        let value = copies
            .answer
            .get_or_init(|| self.answer(spec, verified, &env, &check))
            .clone()?;
        let answer = value.as_deref();
        let generation = if copies.warm.is_some() {
            copies.shared.take()
        } else {
            (spec.share == fastgate_workspace::config::keys::resource::Share::Run)
                .then(|| self.generation(spec, answer))
                .transpose()?
        };
        let (service, prepared) = match copies.warm.clone() {
            Some((id, dir)) => (Some(id), Some(dir)),
            None => (
                None,
                self.prepare(spec, &env, answer, &check, &copies.seed)?,
            ),
        };
        let id = intent
            .as_ref()
            .map(|i| i.entry.token.clone())
            .unwrap_or_else(fastgate_base::RunId::generate);
        let port = port()?;
        let path = self
            .dir
            .path()
            .to_str()
            .ok_or("non UTF-8 resource directory")?;
        let vars = Bindings {
            id: Some(id.as_str()),
            generation: service.as_deref(),
            dir: Some(path),
            prepared: prepared.as_deref(),
            port: Some(&port),
            output: None,
            identity: answer,
            memory: spec.memory(),
            values: None,
        };
        copies.begin(&mut env);
        let mut entry = None;
        if let Some(intent) = intent {
            self.capture.recovery_scope()?;
            let held = intent.register(None, self.dir, &env, &vars)?;
            self.held.push(held.clone());
            entry = Some(held);
        }
        self.steps(spec, (&env, &check), vars, copies, entry.as_ref())?;
        Ok(generation)
    }

    pub(super) fn answer(
        &self,
        spec: &ResourceDef,
        verified: Option<&str>,
        env: &BTreeMap<String, String>,
        check: &WorkCheck,
    ) -> Result<Option<String>> {
        let probe = match (verified, &spec.identity) {
            (Some(value), _) => return Ok(Some(value.to_owned())),
            (None, None) => return Ok(None),
            (None, Some(probe)) => probe,
        };
        let vars = spec.bindings();
        let said = match program(self.root, probe, env, &vars) {
            Ok(tool) => {
                let cmd = command(self.root, probe, &tool, env, &vars)?;
                match identity(&cmd, self.capture, self.remaining()?, &**check)? {
                    Ok(answer) => return Ok(Some(answer)),
                    Err(said) => fault::last(said.as_bytes(), false, &fault::secrets(&cmd)),
                }
            }
            Err(why) => vec![why],
        };
        // A probe can be optional evidence. A command that binds its answer cannot run without it.
        if spec.commands().any(ResourceCommand::binds_identity) {
            let why = format!(
                "the identity command at {} gave no single line, and a command needs {{identity}}",
                probe.run.source
            );
            return Err(ResourceFault::new(why, said));
        }
        Ok(None)
    }

    fn steps(
        &mut self,
        spec: &ResourceDef,
        (env, check): (&BTreeMap<String, String>, &WorkCheck),
        vars: Bindings<'_>,
        copies: &mut Copies<'_>,
        entry: Option<&fastgate_resources::Entry>,
    ) -> Result<()> {
        let mut step_env = env.clone();
        let steps = spec.start.value.iter().chain(&spec.ready);
        for (i, cmd) in steps.enumerate() {
            let file = format!("{OUTPUT}{i}");
            let output = self.dir.path().join(&file);
            if cmd.background.as_ref().is_some_and(|b| b.value) {
                // Fallback capture owns the whole runner tree. It cannot overlap a borrower.
                if !self.capture.can_overlap() {
                    return Err("background resources require independent process isolation".into());
                }
                let tool = program(self.root, cmd, &step_env, &vars)?;
                let child = command(self.root, cmd, &tool, &step_env, &vars)?;
                self.servers.push(Server::start(
                    self.capture.clone(),
                    child,
                    check.clone(),
                    self.server_until,
                    self.uncertain.clone(),
                    spec.share == fastgate_workspace::config::keys::resource::Share::Run,
                    (self.name, cmd.run.source.to_string()),
                )?);
                continue;
            }
            self.dir.new_file(&file)?;
            let vars = Bindings {
                output: output.to_str(),
                ..vars
            };
            let tool = program(self.root, cmd, &step_env, &vars)?;
            let child = command(self.root, cmd, &tool, &step_env, &vars)?;
            let last = i + 1 == spec.start.value.len() + spec.ready.len();
            let mut wrote = None;
            let bound = copies.run(child, last, |child| {
                let result = self.execute(cmd, child, &**check);
                wrote = self.dir.read_bounded(&file, 64 * 1024)?;
                // A command can fail after it wrote a secret, and print it too.
                self.publishing(wrote.as_deref().unwrap_or_default(), entry)?;
                // A file still here later is one whose secrets nobody recorded.
                if wrote.is_some() {
                    self.dir.remove(&file)?;
                }
                result.map(drop)
            })?;
            let bytes = wrote.ok_or("resource command removed its output")?;
            exports(&bytes, bound, &mut step_env)?;
        }
        Ok(())
    }

    pub(super) fn interrupted(&self) -> bool {
        self.cancelled
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
            || self.grant.cancelled()
    }

    pub(super) fn remaining(&self) -> Result<std::time::Duration> {
        self.served()?;
        Ok(self.proceed()?)
    }

    /// The time left, while nothing asks this worker to stop.
    pub(super) fn proceed(&self) -> std::result::Result<std::time::Duration, String> {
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
            Some(server) if Instant::now() < self.until => Err(server.fault()),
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
            let said = fault::kill(self.name, child, output.last(&fault::secrets(child)))?;
            let why = format!("resource command failed at {}", cmd.run.source);
            return Err(ResourceFault::new(why, said));
        }
        if output.is_empty() {
            return Ok(None);
        }
        Ok(fault::kill(self.name, child, output.last(&fault::secrets(child))).err())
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

pub(super) fn exports(
    bytes: &[u8],
    bound: &mut BTreeMap<String, String>,
    step_env: &mut BTreeMap<String, String>,
) -> std::result::Result<(), String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "resource output must be UTF-8")?;
    for line in text.lines() {
        let (key, value) = line
            .split_once('=')
            .ok_or("expected NAME=value in resource output")?;
        if !fastgate_base::env::resource_output_name(key)
            || value.contains(['\0', '\r'])
            || bound.keys().any(|k| k.eq_ignore_ascii_case(key))
        {
            return Err("invalid, reserved or duplicate resource output".into());
        }
        bound.insert(key.into(), value.into());
        step_env.insert(key.into(), value.into());
    }
    Ok(())
}

pub(super) fn port() -> std::result::Result<String, String> {
    Ok(std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|s| s.local_addr())
        .map_err(|_| "cannot allocate a loopback port")?
        .port()
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_export_has_a_name_of_its_own_and_one_plain_value() {
        let read = |text: &[u8]| {
            let mut bound = BTreeMap::from([("LOG".to_owned(), "the target's".to_owned())]);
            let mut step = BTreeMap::new();
            exports(text, &mut bound, &mut step).map(|()| (bound, step))
        };
        let (bound, step) = read(b"FILE=/a/b\nQUERY=x=y\nEMPTY=\n").unwrap();
        assert_eq!(step["QUERY"], "x=y");
        assert_eq!((step.len(), bound.len()), (3, 4));
        for text in [
            &b"PATH=override"[..],
            b"FASTGATE_ID=other",
            b"LOG=override",
            b"log=override",
            b"FILE=one\nFILE=two",
            b"malformed",
            b"FILE=one\0two",
            b"FILE=\xff",
        ] {
            let said = String::from_utf8_lossy(text);
            assert!(read(text).is_err(), "{said}");
        }
    }
}
