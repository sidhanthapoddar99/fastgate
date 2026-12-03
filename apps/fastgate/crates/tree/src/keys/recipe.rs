//! The recipe behind the weak key W: what a unit is, apart from what it asked. The caller names
//! the fields: the unit and rung, the runner and adapter schema, the normalized command, the
//! effective environment, the policy, the grant class, the machine facts, the engine and the
//! unit's reset token. A recipe holds no worktree path.

use crate::frame::{check_text, hasher};
use crate::{Digest, Error, FORMAT, Result};
use std::collections::BTreeMap;

/// One field's value. `Unset` differs from empty bytes, as an unset environment variable differs
/// from an empty one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Value {
    Unset,
    Bytes(Vec<u8>),
    List(Vec<Vec<u8>>),
}

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Recipe {
    fields: BTreeMap<String, Value>,
}

impl Recipe {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets a field once. A second value for one name is refused, so two callers can never both
    /// believe they set it.
    pub fn set(&mut self, name: &str, value: Value) -> Result<()> {
        check_text(name, 255, "recipe field name")?;
        if self.fields.contains_key(name) {
            return Err(Error::Duplicate("recipe fields"));
        }
        self.fields.insert(name.to_owned(), value);
        Ok(())
    }

    /// W: H("weak", format, each field in name order).
    pub fn weak(&self) -> Digest {
        let mut hash = hasher(b"weak");
        hash.u32(FORMAT).count(self.fields.len());
        for (name, value) in &self.fields {
            hash.field(name.as_bytes());
            match value {
                Value::Unset => {
                    hash.field(b"unset");
                }
                Value::Bytes(bytes) => {
                    hash.field(b"bytes").field(bytes);
                }
                Value::List(items) => {
                    hash.field(b"list").count(items.len());
                    for item in items {
                        hash.field(item);
                    }
                }
            }
        }
        hash.finish()
    }
}
