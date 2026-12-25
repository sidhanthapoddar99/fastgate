//! The environment a target's launches start from.

use std::collections::BTreeMap;
use std::ffi::OsString;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchEnv {
    /// The run's variables of the launches.
    pub set: BTreeMap<String, String>,
    /// Whether the launches start from `set` alone instead of over fastgate's own variables.
    pub isolated: bool,
    /// fastgate's own variables that the launches do not inherit.
    pub removed: Vec<String>,
}

impl LaunchEnv {
    /// All that a launch starts with, `inherited` being fastgate's own variables now. `None` when it
    /// inherits one that is not text.
    pub fn whole(
        &self,
        inherited: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Option<BTreeMap<String, String>> {
        let own = |name: &OsString| {
            name.to_str()
                .is_some_and(|name| self.set.contains_key(name))
        };
        let text = |(name, value): (OsString, OsString)| {
            Some((name.into_string().ok()?, value.into_string().ok()?))
        };
        let inherits = self.inherits(inherited).filter(|(name, _)| !own(name));
        let mut all: BTreeMap<_, _> = inherits.map(text).collect::<Option<_>>()?;
        all.extend(self.set.clone());
        Some(all)
    }

    /// What a launch inherits of `inherited`, fastgate's own variables: nothing when isolated,
    /// else all but the removed names.
    pub fn inherits(
        &self,
        inherited: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> impl Iterator<Item = (OsString, OsString)> {
        inherited.into_iter().filter(move |(name, _)| {
            !self.isolated && !self.removed.iter().any(|gone| name == gone.as_str())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_isolated_launch_inherits_nothing_and_another_all_but_its_removed_names() {
        let ambient = || {
            [("KEEP", "1"), ("GONE", "2")]
                .map(|(name, value)| (OsString::from(name), OsString::from(value)))
        };
        let names = |env: &LaunchEnv| -> Vec<OsString> {
            env.inherits(ambient()).map(|(name, _)| name).collect()
        };
        let removed = LaunchEnv {
            removed: vec!["GONE".into()],
            ..LaunchEnv::default()
        };
        assert_eq!(names(&removed), ["KEEP"]);
        let isolated = LaunchEnv {
            isolated: true,
            ..LaunchEnv::default()
        };
        assert!(names(&isolated).is_empty());
    }
}
