//! What a Cargo call takes from outside its own words: the configs above the folder it starts in,
//! the toolchain pinned there, and its variables.

use super::runtime::additions;
use fastgate_base::env::fold_name;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The programs that Cargo starts the compiler through. A Clippy unit keeps the project's out.
const WRAPPERS: [&str; 2] = ["rustc-wrapper", "rustc-workspace-wrapper"];

pub(crate) struct Surroundings {
    configs: Vec<PathBuf>,
    toolchain: Option<String>,
    /// Whether a config or a variable names one of [`WRAPPERS`].
    wrapped: bool,
    /// What the caller and the configs set. Every other variable is as in this process.
    set: BTreeMap<String, String>,
}

impl Surroundings {
    /// Those of a Cargo that starts in `cwd` with the variables in `set` over this process's own.
    pub(crate) fn of(cwd: &Path, set: &BTreeMap<String, String>) -> Result<Self, String> {
        let mut configs = Vec::new();
        let set = set
            .iter()
            .map(|(name, text)| (fold_name(name.clone()), text.clone()));
        let mut set: BTreeMap<_, _> = set.collect();
        let mut wrapped = false;
        let added = additions(
            cwd,
            |name| value(&set, name),
            |config, document| {
                configs.push(config.to_owned());
                let build = document.get("build");
                wrapped |= build.is_some_and(|it| WRAPPERS.iter().any(|key| it.get(key).is_some()));
                Ok(())
            },
        )?;
        set.extend(added);
        wrapped |= WRAPPERS.iter().any(|key| {
            let name = key.to_uppercase().replace('-', "_");
            [format!("CARGO_BUILD_{name}"), name]
                .iter()
                .any(|name| value(&set, name).is_some_and(|text| !text.is_empty()))
        });
        Ok(Self {
            configs,
            toolchain: crate::toolchain::pin(cwd),
            wrapped,
            set,
        })
    }

    /// Whether a build script and the compiler get the same from both calls. In one build folder,
    /// two calls that differ would each run the build scripts again that the other one ran.
    pub(crate) fn same(&self, other: &Self) -> bool {
        !(self.wrapped || other.wrapped)
            && self.configs == other.configs
            && self.toolchain == other.toolchain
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
        for name in ["RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"] {
            let wrapped = || of("one", &[(name, "sccache")]);
            assert!(!wrapped().same(&wrapped()), "{name}: Clippy keeps it out");
            assert!(of("one", &[(name, "")]).same(&of("one", &[(name, "")])));
        }
        std::fs::write(root.join("one/rust-toolchain"), "1.100.1\n").unwrap();
        assert!(!of("one", &[]).same(&of("", &[])), "another toolchain");
        let config = "[build]\nrustc-workspace-wrapper = \"wrap\"\n";
        std::fs::write(root.join("one/.cargo/config.toml"), config).unwrap();
        assert!(
            !of("one", &[]).same(&of("one", &[])),
            "a wrapper in a config"
        );
    }
}
