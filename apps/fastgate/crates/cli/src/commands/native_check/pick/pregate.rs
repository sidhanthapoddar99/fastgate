//! Limit the foreground selection to one eligible speculative grant.

use super::Pick;

impl Pick {
    pub(in crate::commands) fn unit_names(&self) -> impl Iterator<Item = &str> {
        self.units.iter().map(|unit| unit.name.as_str())
    }

    pub(in crate::commands) fn retain_unit(&mut self, name: &str) -> bool {
        self.units.retain(|unit| unit.name == name);
        !self.units.is_empty()
    }
}
