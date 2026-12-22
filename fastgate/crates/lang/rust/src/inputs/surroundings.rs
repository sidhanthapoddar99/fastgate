//! What a Cargo call takes from outside its own words: the configs above the folder it starts in,
//! and its variables.

use super::runtime::additions;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(crate) struct Surroundings {
    configs: Vec<PathBuf>,
    /// What the caller and the configs set. Every other variable is as in this process.
    set: BTreeMap<String, String>,
}

impl Surroundings {
    /// Those of a Cargo that starts in `cwd` with the variables in `set` over this process's own.
    pub(crate) fn of(cwd: &Path, set: &BTreeMap<String, String>) -> Result<Self, String> {
        let mut configs = Vec::new();
        let given = |name: &str| value(set, name);
        let added = additions(cwd, given, |config, _| {
            configs.push(config.to_owned());
            Ok(())
        })?;
        let mut set = set.clone();
        set.extend(added);
        Ok(Self { configs, set })
    }

    /// Whether a build script and the compiler get the same from both calls. In one build folder,
    /// two calls that differ would each run the build scripts again that the other one ran.
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.configs == other.configs
            && self
                .set
                .keys()
                .chain(other.set.keys())
                .all(|name| value(&self.set, name) == value(&other.set, name))
    }
}

fn value(set: &BTreeMap<String, String>, name: &str) -> Option<OsString> {
    set.get(name)
        .map(OsString::from)
        .or_else(|| std::env::var_os(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_calls_are_the_same_when_their_configs_and_variables_are() {
        let dir = tempfile::tempdir().unwrap();
        let root = fastgate_base::path::canonical(dir.path()).unwrap();
        for folder in ["one/.cargo", "two/.cargo", ".cargo"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let config = "[env]\nFLAGS = \"1\"\nPLACE = { value = \"there\", relative = true }\n";
        std::fs::write(root.join(".cargo/config.toml"), config).unwrap();
        std::fs::write(
            root.join("two/.cargo/config.toml"),
            "[alias]\nx = \"check\"\n",
        )
        .unwrap();
        let home = ("CARGO_HOME", root.join("home"));
        let of = |folder: &str, set: &[(&str, &str)]| {
            let set = set.iter().map(|&(name, text)| (name.into(), text.into()));
            let home = (home.0.to_owned(), home.1.to_str().unwrap().to_owned());
            Surroundings::of(&root.join(folder), &set.chain([home]).collect()).unwrap()
        };
        let plain = of("one", &[]);
        assert!(plain.same(&of("", &[])), "the same configs lie above both");
        assert!(!plain.same(&of("two", &[])), "one more config");
        let there = root.join("there");
        let given = [("FLAGS", "1"), ("PLACE", there.to_str().unwrap())];
        assert!(plain.same(&of("one", &given)), "what the config says too");
        for other in [("FLAGS", "2"), ("FG_NOT_SET", "1"), ("FG_NOT_SET", "")] {
            assert!(!plain.same(&of("one", &[other])), "{other:?}");
            assert!(!of("one", &[other]).same(&plain), "{other:?}");
        }
    }
}
