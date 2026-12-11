//! A copy the broker handed out, as every platform names it.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A copy handed out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
