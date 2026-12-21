use super::{ResourceGrant, Server, copies::Copies};
use crate::machine::WorkCheck;
use crate::resource_command::{command, environment, identity, program};
use fastgate_base::fs::claimed::Claimed;
use fastgate_exec::process::capture::{ObservedExit, Retired, Session};
use fastgate_workspace::config::keys::resource::{Bindings, ResourceCommand, ResourceDef};
use std::sync::Arc;
use std::{collections::BTreeMap, path::Path, time::Instant};

pub(super) struct Worker<'a> {
    pub(super) root: &'a Path,
    pub(super) file: &'a Path,
    pub(super) dir: &'a Claimed,
    pub(super) grant: &'a dyn ResourceGrant,
    pub(super) capture: &'a Arc<Session>,
    pub(super) held: &'a mut Vec<fastgate_resources::Entry>,
    pub(super) uncertain: &'a Arc<std::sync::atomic::AtomicBool>,
    pub(super) servers: &'a mut Vec<Server>,
    pub(super) until: Instant,
    pub(super) server_until: Instant,
    pub(super) cancelled: Option<&'a std::sync::atomic::AtomicBool>,
}

impl Worker<'_> {
    pub(super) fn start(
        &mut self,
        intent: Option<super::cleanup::Intent<'_>>,
        spec: &ResourceDef,
        verified: Option<&str>,
        copies: &mut Copies<'_>,
        check: WorkCheck,
    ) -> Result<Option<String>, String> {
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
        };
        copies.begin(&mut env);
        if let Some(intent) = intent {
            self.capture.recovery_scope()?;
            self.held
                .push(intent.register(None, self.dir, &env, &vars)?);
        }
        self.steps(spec, &env, &check, vars, copies)?;
        Ok(generation)
    }

    pub(super) fn answer(
        &self,
        spec: &ResourceDef,
        verified: Option<&str>,
        env: &BTreeMap<String, String>,
        check: &WorkCheck,
    ) -> Result<Option<String>, String> {
        Ok(match (verified, &spec.identity) {
            (Some(value), _) => Some(value.to_owned()),
            (None, Some(probe)) => {
                // A probe can be optional evidence. A command binding its
                // answer still fails expansion before it can start.
                match program(self.root, probe, env, &Bindings::default()) {
                    Ok(tool) => {
                        let cmd = command(self.root, probe, &tool, env, &Bindings::default())?;
                        identity(&cmd, self.capture, self.remaining()?, &**check)?
                    }
                    Err(_) => None,
                }
            }
            _ => None,
        })
    }

    fn steps(
        &mut self,
        spec: &ResourceDef,
        env: &BTreeMap<String, String>,
        check: &WorkCheck,
        vars: Bindings<'_>,
        copies: &mut Copies<'_>,
    ) -> Result<(), String> {
        let mut step_env = env.clone();
        let steps = spec.start.value.iter().chain(&spec.ready);
        for (i, cmd) in steps.enumerate() {
            let file = format!("output-{i}");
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
            let bound = copies.run(child, last, |child| self.execute(cmd, child, &**check))?;
            let bytes = self
                .dir
                .read_bounded(&file, 64 * 1024)?
                .ok_or("resource command removed its output")?;
            self.dir.remove(&file)?;
            exports(&bytes, bound, &mut step_env)?;
        }
        Ok(())
    }

    pub(super) fn interrupted(&self) -> bool {
        self.cancelled
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
            || self.grant.cancelled()
    }

    pub(super) fn remaining(&self) -> Result<std::time::Duration, String> {
        if self.interrupted() || self.servers.iter().any(Server::ended) {
            return Err("resource startup interrupted".into());
        }
        self.until
            .checked_duration_since(Instant::now())
            .ok_or_else(|| "resource deadline expired".into())
    }

    pub(super) fn execute(
        &self,
        cmd: &ResourceCommand,
        child: &std::process::Command,
        check: fastgate_exec::process::capture::WorkCheck<'_>,
    ) -> Result<(), String> {
        let out = self.capture.run_redirected_observed(
            child,
            self.remaining()?,
            None,
            check,
            &mut |_| {
                self.interrupted()
                    || Instant::now() >= self.until
                    || self.servers.iter().any(Server::ended)
            },
        );
        if out.retired != Retired::Proved {
            self.uncertain
                .store(true, std::sync::atomic::Ordering::Release);
            return Err("resource command retirement could not be confirmed".into());
        }
        if !matches!(out.exit, Ok(ObservedExit::Exited(Some(0)))) {
            return Err(format!("resource command failed at {}", cmd.run.source));
        }
        Ok(())
    }
}

pub(super) fn exports(
    bytes: &[u8],
    bound: &mut BTreeMap<String, String>,
    step_env: &mut BTreeMap<String, String>,
) -> Result<(), String> {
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

pub(super) fn port() -> Result<String, String> {
    Ok(std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|s| s.local_addr())
        .map_err(|_| "cannot allocate a loopback port")?
        .port()
        .to_string())
}
