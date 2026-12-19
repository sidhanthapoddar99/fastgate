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
    /// What a cleanup after a crash starts from, to be written down: the variables the launches
    /// inherit of `inherited`, fastgate's own now, under the run's own, and nothing of the
    /// collector's, so a hook never acts on the collector's resources. A value that leads to a
    /// database is left out, because a copy's hook never sees one. A value that holds a secret by
    /// the rule the logs follow is left out too, and returned apart, by name: the caller keeps
    /// only a proof of each, which a collection holds its own values against.
    pub fn recorded(
        &self,
        inherited: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> (Self, BTreeMap<String, String>) {
        let mut set: BTreeMap<String, String> = self
            .inherits(inherited)
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
            .collect();
        set.extend(self.set.clone());
        set.retain(|name, value| !super::leads_to_database(name, value));
        let (withheld, set) = set.into_iter().partition(|(name, value)| {
            !crate::secret::values(std::iter::once((name.as_str(), value.as_str()))).is_empty()
        });
        let launch = Self {
            set,
            isolated: true,
            removed: Vec::new(),
        };
        (launch, withheld)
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
    fn what_is_written_down_holds_what_was_inherited_and_no_secret_or_connection() {
        let env = LaunchEnv {
            set: [
                ("FASTGATE_RUN_DIR", "/run/1"),
                ("FIXTURE_TOKEN", "fixture-sentinel-417"),
                ("UPSTREAM", "postgres://app:fixture-url-pw@h/d"),
                ("APP_CONNECTION", "host=h password=fixture-dsn-pw"),
                ("SHADOWED", "run"),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into(),
            isolated: false,
            removed: vec!["GONE".into()],
        };
        let ambient = [
            ("FIXTURE_NAMESPACE", "a"),
            ("GONE", "x"),
            ("SHADOWED", "ambient"),
        ]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        let (kept, withheld) = env.recorded(ambient);
        let withheld: Vec<_> = withheld.into_iter().collect();
        let token = (
            "FIXTURE_TOKEN".to_owned(),
            "fixture-sentinel-417".to_owned(),
        );
        assert_eq!(
            withheld,
            [token],
            "a secret is returned apart, a connection not at all"
        );
        assert!(kept.isolated, "a collection inherits nothing of its own");
        let kept: Vec<_> = kept.set.into_iter().collect();
        let pairs = [
            ("FASTGATE_RUN_DIR", "/run/1"),
            ("FIXTURE_NAMESPACE", "a"),
            ("SHADOWED", "run"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(kept, pairs);
    }
}
