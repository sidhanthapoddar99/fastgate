//! Immutable image launch with one private loopback mapping.

use crate::{
    Entry, Instance,
    cleanup::Engine,
    docker::{self, Image},
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};
mod ready;
#[cfg(test)]
pub(crate) use ready::successful;

impl Engine {
    pub fn client(&self) -> &Path {
        &self.client
    }

    /// Only an execution miss comes here. A failed inspect alone never permits
    /// a pull. Require a successful empty listing for this local reference.
    pub fn resolve(
        &self,
        names: &BTreeSet<&str>,
        until: Instant,
        allow_pull: bool,
    ) -> Result<(BTreeMap<String, Image>, bool), String> {
        let inspect = || docker::inspect_at(&self.client, names, &self.host, &self.daemon);
        let mut images = inspect()?;
        let pulled = images.len() != names.len() && allow_pull;
        if pulled {
            for name in names.iter().filter(|n| !images.contains_key(**n)) {
                let hits =
                    self.command(&["image", "ls", "--all", "--quiet", "--no-trunc", name])?;
                if !hits.is_empty() || name.starts_with("sha256:") {
                    return Err("Docker could not verify a local image".into());
                }
                let left = until.saturating_duration_since(Instant::now());
                let (ok, _) = docker::ask_for(
                    &self.client,
                    &["--host", &self.host, "pull", "--quiet", name],
                    left.min(Duration::from_secs(300)),
                )?;
                if !ok {
                    return Err("the missing resource image could not be pulled".into());
                }
            }
            images = inspect()?;
        }
        if images.len() != names.len() {
            return Err("the local image is absent or its identity changed".into());
        }
        Ok((images, pulled))
    }

    pub fn create<'a>(
        &self,
        entry: &mut Entry,
        image: &Image,
        port: u16,
        env: impl Iterator<Item = (&'a str, &'a str)>,
        command: &[String],
        until: Instant,
    ) -> Result<Instance, String> {
        let mut args = vec![
            "create".into(),
            "--pull=never".into(),
            "--name".into(),
            format!("resources-fastgate-{}", entry.token),
            "--memory".into(),
            entry.memory.to_string(),
            "--memory-swap".into(),
            entry.memory.to_string(),
            "--publish".into(),
            format!("127.0.0.1::{port}/tcp"),
        ];
        for (key, value) in entry.labels() {
            args.extend(["--label".into(), format!("{key}={value}")]);
        }
        for (key, value) in env {
            args.extend(["--env".into(), format!("{key}={value}")]);
        }
        args.push(image.id.clone());
        args.extend(command.iter().cloned());
        let mut pinned = vec!["--host", &self.host];
        pinned.extend(args.iter().map(String::as_str));
        let left = until.saturating_duration_since(Instant::now());
        let (ok, id) = docker::ask_for(&self.client, &pinned, left.min(Entry::CREATE_LIMIT))?;
        if !ok {
            entry.rejected = true;
            return Err(format!(
                "could not create container for resource {}",
                entry.name
            ));
        }
        self.instance(entry, id.trim())
    }

    pub fn start(
        &self,
        entry: &Entry,
        image: &Image,
        port: u16,
        http: Option<&str>,
        until: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<u16, String> {
        let instance = entry
            .instance
            .as_ref()
            .ok_or("missing container registration")?;
        let id = &instance.id;
        self.command(&["start", id])
            .map_err(|_| format!("could not start resource {}", entry.name))?;
        let host = self.mapping(entry, image, port)?;
        ready::wait(self, id, host, http, until, cancelled)?;
        Ok(host)
    }

    pub fn mapping(&self, entry: &Entry, image: &Image, port: u16) -> Result<u16, String> {
        let id = &entry
            .instance
            .as_ref()
            .ok_or("missing container identity")?
            .id;
        let line = self.command(&["container","inspect","--format",
            "{{.Image}} {{.State.Running}} {{.HostConfig.Memory}} {{.HostConfig.MemorySwap}} {{json .NetworkSettings.Ports}}",id])?;
        let prefix = format!("{} true {} {} ", image.id, entry.memory, entry.memory);
        let ports = line
            .strip_prefix(&prefix)
            .ok_or("container stopped or image or memory limit differs")?;
        mapped(ports, port)
    }
}

pub(crate) fn mapped(text: &str, port: u16) -> Result<u16, String> {
    let ports: serde_json::Value = serde_json::from_str(text).map_err(|_| "invalid port map")?;
    let bindings = ports[format!("{port}/tcp")]
        .as_array()
        .ok_or("port was not published")?;
    let [binding] = &bindings[..] else {
        return Err("ambiguous published port".into());
    };
    if binding["HostIp"] != "127.0.0.1" {
        return Err("resource mapping is not loopback".into());
    }
    binding["HostPort"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .filter(|p| *p != 0)
        .ok_or_else(|| "missing host port".into())
}
