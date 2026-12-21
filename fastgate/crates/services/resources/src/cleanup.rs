//! Recover a stopped or running container by queue receipt. Names never
//! authorize deletion. Absence needs a successful query of the same engine.

use crate::{
    Entry, Instance, Journal, docker,
    receipt::{tag, valid_id},
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;

pub struct Engine {
    pub(crate) client: PathBuf,
    pub(crate) host: String,
    pub(crate) daemon: String,
    identity: String,
}

impl Engine {
    pub fn connect() -> Result<Self, String> {
        let client = docker::client()?;
        let (host, engine) = docker::local_engine(&client)?;
        let identity = format!("{host}\n{engine}");
        Ok(Self {
            client,
            host,
            daemon: engine,
            identity,
        })
    }

    pub fn identity(&self) -> &str {
        &self.identity
    }

    pub fn command(&self, args: &[&str]) -> Result<String, String> {
        let mut pinned = vec!["--host", &self.host];
        pinned.extend_from_slice(args);
        let (success, text) = docker::ask(&self.client, &pinned)?;
        if !success {
            return Err("Docker could not verify the service".into());
        }
        Ok(text.trim().to_owned())
    }

    fn find(&self, entry: &Entry) -> Result<Option<String>, String> {
        let filter = match &entry.instance {
            Some(instance) => format!("id={}", instance.id),
            None => format!("label=fastgate.resource={}", entry.token),
        };
        let id = self.command(&[
            "container",
            "ls",
            "--all",
            "--quiet",
            "--no-trunc",
            "--filter",
            &filter,
        ])?;
        if id.is_empty() {
            return Ok(None);
        }
        if !valid_id(&id) || entry.instance.as_ref().is_some_and(|i| i.id != id) {
            return Err("ambiguous resource identity".into());
        }
        Ok(Some(id))
    }

    pub fn instance(&self, entry: &Entry, id: &str) -> Result<Instance, String> {
        if !valid_id(id) {
            return Err("invalid container ID".into());
        }
        let text = self.command(&[
            "container",
            "inspect",
            "--format",
            "{{.Id}}\t{{json .Config.Labels}}\t{{json .Mounts}}",
            id,
        ])?;
        owned(entry, id, &text)
    }

    // The container may already be gone after an interrupted removal. Only
    // remove an exact recorded ID, without force so an in-use volume stays.
    fn retire_volume(&self, volume: &str) -> Result<(), String> {
        if !valid_id(volume) {
            return Err("unverified anonymous volume ID".into());
        }
        let filter = format!("name=^{volume}$");
        let listed = || self.command(&["volume", "ls", "--quiet", "--filter", &filter]);
        let name = listed()?;
        if name.is_empty() {
            return Ok(());
        }
        if name != volume {
            return Err("ambiguous anonymous volume ID".into());
        }
        self.command(&["volume", "rm", volume])?;
        if !listed()?.is_empty() {
            return Err("anonymous storage remains after removal".into());
        }
        Ok(())
    }

    /// The caller holds either the private handout or proof from the queue that
    /// its entire worker has exited. Retain volume names over an interrupted rm.
    pub fn retire(&self, entry: &mut Entry, journal: &dyn Journal) -> Result<(), String> {
        if entry.owner.engine != tag(self.identity.as_bytes()) {
            return Err("the local Docker engine changed".into());
        }
        if let Some(id) = self.find(entry)? {
            let found = self.instance(entry, &id)?;
            match &entry.instance {
                Some(prior) if prior != &found => return Err("container storage changed".into()),
                None => {
                    let bound = entry.bind(found)?;
                    journal.change(Some(&entry.encode()?), Some(&bound.encode()?))?;
                    *entry = bound;
                }
                _ => {}
            }
            self.command(&["rm", "-f", "-v", &id])?;
            if self.find(entry)?.is_some() {
                return Err("container still present after removal".into());
            }
        } else if entry.pending() {
            return Err("container creation may still be in progress. Retry fastgate resources gc after the creation window".into());
        }
        if let Some(instance) = &entry.instance {
            for volume in &instance.volumes {
                self.retire_volume(volume)?;
            }
        }
        let (host, engine) = docker::local_engine(&self.client)?;
        if self.identity != format!("{host}\n{engine}") {
            return Err("could not confirm the original Docker engine".into());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Mount {
    #[serde(rename = "Type")]
    kind: String,
    #[serde(rename = "Name", default)]
    name: String,
}

pub(crate) fn owned(entry: &Entry, id: &str, text: &str) -> Result<Instance, String> {
    let [actual, labels, mounts] = text.split('\t').collect::<Vec<_>>()[..] else {
        return Err("incomplete ownership proof".into());
    };
    let labels: BTreeMap<String, String> =
        serde_json::from_str(labels).map_err(|_| "invalid container labels")?;
    if actual != id
        || !valid_id(id)
        || entry
            .labels()
            .iter()
            .any(|(k, v)| labels.get(*k) != Some(v))
    {
        return Err("container identity or resource labels changed".into());
    }
    let mounts: Vec<Mount> =
        serde_json::from_str(mounts).map_err(|_| "unknown storage ownership")?;
    let mut volumes = Vec::new();
    for mount in mounts {
        if mount.kind != "volume" || !valid_id(&mount.name) {
            return Err("unexpected container mount".into());
        }
        volumes.push(mount.name);
    }
    volumes.sort();
    Ok(Instance {
        id: id.to_owned(),
        volumes,
    })
}
