//! The environment a target's launches start from, which the hooks around each launch's database
//! copy start from too, so a hook sees no variable its launch and its pass key do not.

use std::collections::BTreeMap;
use std::ffi::OsString;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LaunchEnv {
    /// The run's variables of the launches.
    pub set: BTreeMap<String, String>,
    /// Whether the launches start from `set` alone instead of over fastgate's own variables.
    pub isolated: bool,
    /// fastgate's own variables that the launches do not inherit.
    pub removed: Vec<String>,
}

impl LaunchEnv {
    /// The same without any variable that holds a secret by the rule the logs follow, so it can
    /// be written down for a cleanup after a crash.
    pub fn without_secrets(&self) -> Self {
        let mut kept = self.clone();
        kept.set.retain(|name, value| {
            crate::secret::values(std::iter::once((name.as_str(), value.as_str()))).is_empty()
        });
        kept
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

    #[test]
    fn what_is_written_down_holds_no_secret() {
        let env = LaunchEnv {
            set: [
                ("FASTGATE_RUN_DIR", "/run/1"),
                ("FIXTURE_TOKEN", "fixture-sentinel-417"),
                ("UPSTREAM", "postgres://app:fixture-url-pw@h/d"),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into(),
            ..LaunchEnv::default()
        };
        let kept: Vec<_> = env.without_secrets().set.into_keys().collect();
        assert_eq!(kept, ["FASTGATE_RUN_DIR"]);
    }
}
