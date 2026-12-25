//! Preserve Go's GOFLAGS precedence and use the same trimpath decision for every `go` call of a target.

use crate::goflags;
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub struct Trimpath {
    source: Source,
    enabled: Option<bool>,
}

#[derive(Clone, Copy)]
enum Source {
    Default,
    Setting,
    TargetFlags,
    InheritedFlags,
}

impl Trimpath {
    pub fn of(setting: Option<bool>, env: &BTreeMap<String, String>) -> Self {
        Self::resolve(setting, env, || std::env::var_os("GOFLAGS"))
    }

    fn resolve(
        setting: Option<bool>,
        env: &BTreeMap<String, String>,
        inherited: impl FnOnce() -> Option<std::ffi::OsString>,
    ) -> Self {
        let flag = match env.get("GOFLAGS") {
            Some(value) => from_flags(value.as_bytes()).map(|value| (Source::TargetFlags, value)),
            None => inherited()
                .and_then(|value| from_flags(value.as_encoded_bytes()))
                .map(|value| (Source::InheritedFlags, value)),
        };
        let (source, enabled) = flag.unwrap_or(match setting {
            Some(value) => (Source::Setting, Some(value)),
            None => (Source::Default, Some(true)),
        });
        Self { source, enabled }
    }

    pub(crate) fn argument(self) -> Option<&'static str> {
        match (self.source, self.enabled) {
            (Source::Default | Source::Setting, Some(true)) => Some("-trimpath"),
            (Source::Setting, Some(false)) => Some("-trimpath=false"),
            _ => None,
        }
    }

    /// What stops Go from trimming the paths it builds in, when it does. A flag in GOFLAGS wins
    /// over the key, so the key is no answer to it.
    pub fn turn_off(self) -> Option<&'static str> {
        (self.enabled == Some(true)).then_some(match self.source {
            Source::Default | Source::Setting => {
                "write `trimpath: false` in `.fastgate/languages/go.yaml`"
            }
            Source::TargetFlags => "remove -trimpath from the target's GOFLAGS",
            Source::InheritedFlags => "remove -trimpath from the GOFLAGS that fastgate inherits",
        })
    }

    pub fn reason(self) -> String {
        let state = match self.enabled {
            Some(true) => "enabled",
            Some(false) => "disabled",
            None => "invalid",
        };
        let source = match self.source {
            Source::Default => "the fastgate default",
            Source::Setting => "the target's trimpath setting",
            Source::TargetFlags => "target GOFLAGS",
            Source::InheritedFlags => "inherited GOFLAGS",
        };
        format!("Go trimpath is {state} by {source}")
    }
}

/// The last trimpath flag wins. Keep invalid values visible to Go's own flag validation.
fn from_flags(input: &[u8]) -> Option<Option<bool>> {
    goflags::last(input, "trimpath").map(|value| match value {
        None => Some(true),
        Some(b"1" | b"t" | b"T" | b"true" | b"TRUE" | b"True") => Some(true),
        Some(b"0" | b"f" | b"F" | b"false" | b"FALSE" | b"False") => Some(false),
        Some(_) => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_whole_flags_using_go_quoting_and_last_value() {
        assert_eq!(from_flags(b"'-tags=a -trimpath=false'"), None);
        assert_eq!(
            from_flags(b"-trimpathxxx=true -trimpath -race"),
            Some(Some(true))
        );
        assert_eq!(
            from_flags(b"-trimpath\t\"--trimpath=FALSE\""),
            Some(Some(false))
        );
        assert_eq!(from_flags(b"-trimpath=maybe"), Some(None));
    }

    #[test]
    fn a_target_go_flags_value_replaces_inherited_go_flags() {
        let target = BTreeMap::from([("GOFLAGS".into(), "-trimpath".into())]);
        let inherited = || Some("-trimpath=false".into());
        let chosen = Trimpath::resolve(Some(false), &target, inherited);
        assert_eq!(chosen.argument(), None);
        assert_eq!(chosen.reason(), "Go trimpath is enabled by target GOFLAGS");
        let target = BTreeMap::from([("GOFLAGS".into(), "-trimpath=false".into())]);
        let chosen = Trimpath::resolve(None, &target, || Some("-trimpath".into()));
        assert_eq!(chosen.reason(), "Go trimpath is disabled by target GOFLAGS");
        let cleared = BTreeMap::from([("GOFLAGS".into(), String::new())]);
        let chosen = Trimpath::resolve(None, &cleared, inherited);
        assert_eq!(chosen.argument(), Some("-trimpath"));
    }
}
