//! A copy the broker handed out, as every platform names it.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A copy handed out.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handed {
    pub name: String,
    pub shard: usize,
    pub schemas: Vec<String>,
    /// The variables a case gets, bound to this copy.
    pub env: BTreeMap<String, String>,
    /// One URL per schema.
    pub urls: Vec<String>,
    /// The password of the copy's own role, which the URLs hold too.
    pub password: String,
}

impl std::fmt::Debug for Handed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handed")
            .field("name", &self.name)
            .field("shard", &self.shard)
            .field("schemas", &self.schemas)
            .finish_non_exhaustive()
    }
}
