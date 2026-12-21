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

    pub fn encode(&self) -> Result<String, String> {
        let data = serde_json::to_string(self).map_err(|_| "cannot record resource intent")?;
        Ok(format!("{}{}/{data}", Self::PREFIX, self.owner.home))
    }

    pub fn home_prefix(home: &str) -> String {
        format!("{}{}/", Self::PREFIX, tag(home.as_bytes()))
    }

    pub fn decode(key: &str, home: &str, run: &str, seq: u64) -> Result<Option<Self>, String> {
        let Some(data) = key.strip_prefix(&Self::home_prefix(home)) else {
            return Ok(None);
        };
        let entry: Self = serde_json::from_str(data).map_err(|_| "invalid container receipt")?;
        if entry.owner.run != run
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
