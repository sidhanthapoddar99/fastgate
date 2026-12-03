//! The recipe behind the weak key W: what a unit is, apart from what it asked. The caller names
//! the fields: the unit and rung, the runner and adapter schema, the normalized command, the
//! effective environment, the policy, the grant class, the machine facts and the unit's reset
//! token. A recipe holds no worktree path or fastgate build identity.

use crate::frame::{check_text, hasher};
use crate::{Digest, Error, FORMAT, PROOF_VERSION, Result};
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

    /// W: H("weak", format, proof version, each field in name order).
    pub fn weak(&self) -> Digest {
        self.weak_for_proof(PROOF_VERSION)
    }

    /// W after an explicit reset. With no token the ordinary recipe key is still used.
    pub fn weak_with_reset(&self, token: &[u8; 16]) -> Digest {
        let mut hash = hasher(b"weak reset");
        hash.digest(&self.weak()).field(token);
        hash.finish()
    }

    fn weak_for_proof(&self, version: u32) -> Digest {
        let mut hash = hasher(b"weak");
        hash.u32(FORMAT).u32(version).count(self.fields.len());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pass_digest;

    #[test]
    fn changing_the_proof_version_changes_the_recipe_and_pass_digest() {
        let recipe = Recipe::new();
        let current = recipe.weak();
        let raised = recipe.weak_for_proof(PROOF_VERSION + 1);
        let answers = Digest::of(b"same answers");
        assert_ne!(current, raised);
        assert_ne!(
            pass_digest(&current, &answers),
            pass_digest(&raised, &answers)
        );
    }
}
