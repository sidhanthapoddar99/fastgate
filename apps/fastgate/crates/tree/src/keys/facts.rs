//! Facts: machine and launch values a run depended on that are not files.

use crate::frame::{check_text, hasher};
use crate::{Digest, Error, Result};
use std::collections::BTreeMap;

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Facts {
    values: BTreeMap<String, Vec<u8>>,
}

impl Facts {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a fact once. A second value for one name is refused.
    pub fn insert(&mut self, name: &str, value: &[u8]) -> Result<()> {
        check_text(name, 255, "fact name")?;
        if self.values.contains_key(name) {
            return Err(Error::Duplicate("facts"));
        }
        self.values.insert(name.to_owned(), value.to_vec());
        Ok(())
    }

    /// H("facts", n, name and H(value) for each fact in name order).
    pub fn digest(&self) -> Digest {
        let mut hash = hasher(b"facts");
        hash.count(self.values.len());
        for (name, value) in &self.values {
            let mut inner = hasher(b"fact");
            inner.field(value);
            hash.field(name.as_bytes()).digest(&inner.finish());
        }
        hash.finish()
    }
}
