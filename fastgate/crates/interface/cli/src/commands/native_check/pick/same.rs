//! Whether a check still means the same after the recipes before it wrote their files.

use super::Pick;
use std::collections::BTreeSet;

impl Pick {
    /// Whether both check the same, leaving out the files that recipes `made`: one of them may be
    /// new, or differ from the commit now.
    pub(in crate::commands::native_check) fn same(
        &self,
        other: &Self,
        made: &BTreeSet<String>,
    ) -> bool {
        let Self {
            kind,
            base,
            paths,
            files,
            tracked,
            configuration,
            outside,
            units,
            commands,
            changed_configs,
            gate_sources,
            warnings,
            checkers,
            lone,
            whole,
        } = self;
        let own = |name: &&String| !made.contains(*name);
        paths.iter().filter(own).eq(other.paths.iter().filter(own))
            && files.iter().filter(own).eq(other.files.iter().filter(own))
            && (kind, base) == (&other.kind, &other.base)
            && (lone, whole) == (&other.lone, &other.whole)
            && (tracked, outside) == (&other.tracked, &other.outside)
            && (units, commands) == (&other.units, &other.commands)
            && (configuration, changed_configs) == (&other.configuration, &other.changed_configs)
            && (gate_sources, warnings) == (&other.gate_sources, &other.warnings)
            && checkers == &other.checkers
    }
}
