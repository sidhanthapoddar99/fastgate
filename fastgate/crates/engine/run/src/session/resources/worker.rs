use super::{In, ResourceGrant, Server};
use crate::resource_command::{command, environment, identity, programs};
use fastgate_base::fs::claimed::Claimed;
use fastgate_exec::process::capture::Session;
use fastgate_workspace::config::keys::resource::{Bindings, ResourceCommand};
use std::sync::Arc;
use std::{collections::BTreeMap, path::Path, time::Instant};

pub(super) struct Worker<'a> {
    pub(super) root: &'a Path,
    pub(super) dir: &'a Claimed,
    pub(super) grant: &'a dyn ResourceGrant,
    pub(super) capture: &'a Arc<Session>,
    pub(super) servers: &'a mut Vec<Server>,
    pub(super) until: Instant,
}

impl Worker<'_> {
    pub(super) fn start(
        &mut self,
        spec: &fastgate_workspace::config::keys::resource::ResourceDef,
        verified: Option<&str>,
        bound: &mut BTreeMap<String, String>,
        t: &In<'_>,
    ) -> Result<(), String> {
        let env = environment();
        let tools = programs(self.root, spec, &env)?;
        let answer = match (verified, &spec.identity) {
            (Some(value), _) => Some(value.to_owned()),
            (None, Some(probe)) => Some(identity(self.root, probe, &tools[0], &env)?),
            _ => None,
        };
        let id = fastgate_base::RunId::generate();
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .and_then(|s| s.local_addr())
            .map_err(|_| "cannot allocate a loopback port")?
            .port()
            .to_string();
        let path = self
            .dir
            .path()
            .to_str()
            .ok_or("non UTF-8 resource directory")?;
        let vars = Bindings {
            id: Some(id.as_str()),
            dir: Some(path),
            port: Some(&port),
            output: None,
            identity: answer.as_deref(),
        };
        let steps = spec.start.value.iter().chain(&spec.ready);
        for (i, (cmd, tool)) in steps
            .zip(tools.iter().skip(usize::from(spec.identity.is_some())))
            .enumerate()
        {
            let file = format!("output-{i}");
            let output = self.dir.path().join(&file);
            if cmd.background.as_ref().is_some_and(|b| b.value) {
                // Fallback capture owns the whole runner tree. It cannot overlap a borrower.
                if !self.capture.can_overlap() {
                    return Err("background resources require independent process isolation".into());
                }
                let child = command(self.root, cmd, tool, &env, &vars)?;
                let check = t
                    .share
                    .work_check()
                    .ok_or("missing worker admission check")?;
                self.servers.push(Server::start(
                    self.capture.clone(),
                    child,
                    check,
                    self.until,
                )?);
                continue;
            }
            self.dir.new_file(&file)?;
            let vars = Bindings {
                output: output.to_str(),
                ..vars
            };
            self.execute(cmd, tool, &vars, t)?;
            let bytes = self
                .dir
                .read_bounded(&file, 64 * 1024)?
                .ok_or("resource command removed its output")?;
            self.dir.remove(&file)?;
            exports(&bytes, bound)?;
        }
        Ok(())
    }

    fn execute(
        &mut self,
        cmd: &ResourceCommand,
        tool: &str,
        vars: &Bindings<'_>,
        t: &In<'_>,
    ) -> Result<(), String> {
        if self.grant.cancelled() {
            return Err("resource acquisition cancelled".into());
        }
        let command = command(self.root, cmd, tool, &environment(), vars)?;
        let limit = self
            .until
            .checked_duration_since(Instant::now())
            .ok_or("resource deadline expired")?;
        let check = t.share.work_check();
        let out = self
            .capture
            .run_checked(
                &command,
                limit,
                65536usize,
                check.as_ref().map(|f| &**f as _),
            )
            .map_err(|_| "resource command could not complete")?;
        if out.code != Some(0) {
            return Err(format!("resource command failed at {}", cmd.run.source));
        }
        Ok(())
    }
}

fn exports(bytes: &[u8], bound: &mut BTreeMap<String, String>) -> Result<(), String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "resource output must be UTF-8")?;
    for line in text.lines() {
        let (key, value) = line
            .split_once('=')
            .ok_or("expected NAME=value in resource output")?;
        if !fastgate_base::env::worker_urls_name(key)
            || value.contains(['\0', '\r'])
            || bound.keys().any(|k| k.eq_ignore_ascii_case(key))
        {
            return Err("invalid, reserved or duplicate resource output".into());
        }
        bound.insert(key.into(), value.into());
    }
    Ok(())
}
