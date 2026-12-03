//! The gate root G: the name of a gate whose every unit was credited through its own pass. It is
//! an identity for a landing to look for, never a shortcut around a unit's proof.

use crate::frame::{check_text, hasher, in_order};
use crate::{Digest, Result};

/// What a gate was asked: its mode, its base, its selection as the caller encodes it, and the
/// declaration of its hook, if one is declared.
#[derive(Clone, Copy, Debug)]
pub struct Gate<'a> {
    pub mode: &'a str,
    pub base: Option<&'a str>,
    pub selection: &'a [u8],
    pub hook: Option<&'a [u8]>,
}

impl Gate<'_> {
    /// G = H("gate", mode, base, selection, each unit and its K in name order, hook). The order
    /// `units` come in does not matter; a unit named twice is refused.
    pub fn root(&self, units: &[(&str, Digest)]) -> Result<Digest> {
        check_text(self.mode, 255, "gate mode")?;
        if let Some(base) = self.base {
            check_text(base, 255, "gate base")?;
        }
        let mut units = units.to_vec();
        units.sort_by(|a, b| a.0.cmp(b.0));
        for pair in units.windows(2) {
            in_order(&pair[0].0, &pair[1].0, "units")?;
        }
        let mut hash = hasher(b"gate");
        hash.field(self.mode.as_bytes());
        hash.field(self.base.unwrap_or_default().as_bytes());
        hash.field(self.selection).count(units.len());
        for (unit, key) in &units {
            check_text(unit, 255, "unit name")?;
            hash.field(unit.as_bytes()).digest(key);
        }
        match self.hook {
            None => hash.field(b"no hook"),
            Some(hook) => hash.field(b"hook").field(hook),
        };
        Ok(hash.finish())
    }
}
