//! Opaque queue handles carry ownership and disposal evidence only.
use fastgate_base::RunId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub home: String,
    pub engine: String,
    pub run: String,
    pub seq: u64,
}

pub(crate) fn tag(input: &[u8]) -> String {
    fastgate_base::hex::encode(Sha256::digest(input))
}

impl Owner {
    pub fn new(home: &str, engine: &str, run: &str, seq: u64) -> Self {
        Self {
            home: tag(home.as_bytes()),
            engine: tag(engine.as_bytes()),
            run: run.into(),
            seq,
        }
    }

    pub fn intent(&self, name: &str, memory: u64) -> Entry {
        Entry {
            owner: self.clone(),
            token: RunId::generate(),
            issued_ms: fastgate_base::time::now_ms(),
            rejected: false,
            name: name.into(),
            memory,
            instance: None,
            stop: None,
            pin: None,
            kept: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub owner: Owner,
    pub token: RunId,
    issued_ms: u64,
    // Only the caller that observed a normal rejection can use it after
    // confirming absence. A recovered intent still needs the full window.
    #[serde(skip)]
    pub(crate) rejected: bool,
    pub name: String,
    pub memory: u64,
    pub instance: Option<Instance>,
    /// Identity of the private folder and digest of the original stop plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<Stop>,
    /// A private copy pins this generation through successful retirement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<Pin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<Prepared>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prepared {
    pub port: String,
    /// None before publication and once a release has started.
    pub proof: Option<String>,
    pub releasing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub service: String,
    pub generation: RunId,
    folder: (u64, u64),
}

impl Pin {
    pub fn for_service(entry: &Entry) -> Result<Self, String> {
        let stop = entry
            .stop
            .as_ref()
            .ok_or("missing prepared service folder")?;
        Ok(Self {
            service: entry.owner.run.clone(),
            generation: entry.token.clone(),
            folder: stop.folder,
        })
    }

    pub fn prepared_folder(
        &self,
        area: &std::path::Path,
    ) -> Result<fastgate_base::fs::claimed::Claimed, String> {
        fastgate_base::fs::claimed::Claimed::reopen_claim(
            &area.join(self.generation.as_str()),
            self.folder,
        )
    }

    fn directory(&self, area: &std::path::Path) -> Result<fastgate_base::fs::dir::Dir, String> {
        let path = area.join(self.generation.as_str());
        let dir = fastgate_base::fs::dir::Dir::open_unlinked(&path)
            .map_err(|_| "cannot open the prepared service folder")?;
        let id = dir
            .id()
            .map_err(|_| "cannot identify the prepared service folder")?;
        if (id.device, id.inode) != self.folder {
            return Err("prepared service folder changed".into());
        }
        Ok(dir)
    }

    // Set the idle clock before the pin disappears. Concurrent copies
    // cannot age the service out while any of their receipts still exist.
    pub fn returned(&self, area: &std::path::Path) -> Result<(), String> {
        self.directory(area)?
            .file()
            .set_modified(std::time::SystemTime::now())
            .map_err(|_| "cannot record prepared service use".into())
    }

    pub fn idle(&self, area: &std::path::Path) -> Result<std::time::Duration, String> {
        let modified = self
            .directory(area)?
            .file()
            .metadata()
            .and_then(|m| m.modified())
            .map_err(|_| "cannot check prepared service use")?;
        Ok(modified.elapsed().unwrap_or_default())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stop {
    pub folder: (u64, u64),
    pub data: (u64, u64),
    pub order: usize,
    pub runner_memory: u64,
    pub cleanup_scope: Option<String>,
    pub retried: bool,
    pub phase: Phase,
}

impl Stop {
    pub fn recovery_memory(&self, generation: bool) -> u64 {
        if generation {
            self.runner_memory.min(256 << 20)
        } else {
            self.runner_memory
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Staging,
    Ready { digest: String },
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instance {
    pub id: String,
    pub volumes: Vec<String>,
}

pub(crate) fn valid_id(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())
}

impl Entry {
    pub(crate) const CREATE_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

    // A disconnected client can leave a create in the daemon. Allow the request
    // window and one more for that daemon to finish before trusting an empty list.
    pub(crate) fn pending(&self) -> bool {
        let age = fastgate_base::time::now_ms().saturating_sub(self.issued_ms);
        !self.rejected
            && self.instance.is_none()
            && u128::from(age) < 2 * Self::CREATE_LIMIT.as_millis()
    }

    pub const PREFIX: &'static str = "container/1/";

    pub fn labels(&self) -> [(&'static str, String); 3] {
        [
            ("fastgate.home", self.owner.home.clone()),
            (
                "fastgate.lease",
                format!("{}-{}", self.owner.run, self.owner.seq),
            ),
            ("fastgate.resource", self.token.to_string()),
        ]
    }

    pub fn bind(&self, instance: Instance) -> Result<Self, String> {
        if !valid_id(&instance.id) || !instance.volumes.iter().all(|v| valid_id(v)) {
            return Err("invalid container ID or anonymous volume name".into());
        }
        Ok(Self {
            instance: Some(instance),
            ..self.clone()
        })
    }

    pub fn change_receipt(
        old: Option<&str>,
        new: Option<&str>,
        home: &str,
        owner: &Owner,
    ) -> Result<Self, String> {
        let read = |key| {
            Self::decode(key, home, &owner.run, owner.seq)?
                .filter(|e| e.owner == *owner)
                .ok_or_else(|| "foreign resource owner".to_owned())
        };
        let before = old.map(read).transpose()?;
        let after = new.map(read).transpose()?;
        if let (Some(a), Some(b)) = (&before, &after)
            && (a.token != b.token || a.name != b.name || a.memory != b.memory || a.pin != b.pin)
        {
            return Err("resource receipt identity changed".into());
        }
        before
            .or(after)
            .ok_or_else(|| "missing resource receipt".to_owned())
    }

    pub fn encode(&self) -> Result<String, String> {
        let data = serde_json::to_string(self).map_err(|_| "cannot record resource intent")?;
        let prefix = match &self.pin {
            None => format!("{}{}/", Self::PREFIX, self.owner.home),
            Some(pin) if valid_id(&pin.service) && self.instance.is_none() => {
                format!(
                    "{}{}/",
                    Self::pin_prefix(&self.owner.home, &pin.service),
                    pin.generation
                )
            }
            Some(_) => return Err("invalid generation pin".into()),
        };
        Ok(format!("{prefix}{data}"))
    }

    pub fn pin_prefix(home_tag: &str, service: &str) -> String {
        let base = format!("{}{home_tag}/copy/", Self::PREFIX);
        if service.is_empty() {
            base
        } else {
            format!("{base}{service}/")
        }
    }

    pub fn copy_prefix(&self) -> String {
        format!(
            "{}{}/",
            Self::pin_prefix(&self.owner.home, &self.owner.run),
            self.token
        )
    }

    /// The name and the memory that a receipt of any home states, for a person to read. Only
    /// [`Self::decode`] checks a receipt.
    pub fn stated(key: &str) -> Option<(String, u64)> {
        let data = key.strip_prefix(Self::PREFIX)?;
        let data = serde_json::from_str::<serde_json::Value>(&data[data.find('{')?..]).ok()?;
        Some((data["name"].as_str()?.to_owned(), data["memory"].as_u64()?))
    }

    pub fn home_prefix(home: &str) -> String {
        format!("{}{}/", Self::PREFIX, tag(home.as_bytes()))
    }

    pub fn decode(key: &str, home: &str, run: &str, seq: u64) -> Result<Option<Self>, String> {
        let Some(data) = key.strip_prefix(&Self::home_prefix(home)) else {
            return Ok(None);
        };
        // Re-encoding below must reproduce the exact prefix from the receipt.
        let start = data.find('{').ok_or("missing resource receipt")?;
        let entry: Self =
            serde_json::from_str(&data[start..]).map_err(|_| "invalid container receipt")?;
        if entry.kept.is_some()
            && (entry.pin.is_some() || !valid_id(run) || entry.instance.is_some())
            || entry.owner.run != run
            || entry.owner.seq != seq
            || entry.encode()? != key
            || !valid_id(&entry.owner.engine)
            || entry.stop.as_ref().is_some_and(|stop| {
                matches!(&stop.phase,Phase::Ready{digest} if !valid_id(digest))
                    || entry.instance.is_some()
            })
            || entry.memory == 0
        {
            return Err("container registration changed".into());
        }
        if let Some(instance) = &entry.instance {
            entry.bind(instance.clone())?;
        }
        Ok(Some(entry))
    }
}
