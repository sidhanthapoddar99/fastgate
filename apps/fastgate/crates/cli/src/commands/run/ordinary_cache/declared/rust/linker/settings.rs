//! Find explicit linker settings without accepting executable overrides we cannot verify.

use super::{Binding, Inventory, unreadable};
use crate::commands::run::ordinary_cache::declared::rust::refusal;
use fastgate_cache::Unkeyable;
use fastgate_observe::{InputKind, ordinary::InputStamp};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    path::Path,
    time::Instant,
};

pub(in super::super) struct Settings {
    programs: BTreeSet<String>,
    configs: Vec<Binding>,
    unverified_env: bool,
    unverified_flags: bool,
}

impl Settings {
    pub(in super::super) fn new(
        cwd: &Path,
        environment: &[(OsString, OsString)],
    ) -> Result<Self, Unkeyable> {
        let mut settings = Self {
            programs: BTreeSet::new(),
            configs: Vec::new(),
            unverified_env: false,
            unverified_flags: false,
        };
        for (name, value) in environment {
            let name = name.to_string_lossy();
            if name.starts_with("CARGO_TARGET_") && name.ends_with("_LINKER") {
                settings.add_program(cwd, value.to_str().ok_or_else(unreadable)?)?;
            }
            settings.unverified_env |= loader_override(&name);
            settings.unverified_flags |=
                rustflags(&name) && value.to_str().is_none_or(linker_flags);
        }
        Ok(settings)
    }

    pub(in super::super) fn add_config(
        &mut self,
        binding: Binding,
        config: &toml::Value,
    ) -> Result<(), Unkeyable> {
        if let Some(env) = config.get("env").and_then(toml::Value::as_table) {
            self.unverified_env |= env
                .keys()
                .any(|name| name == "PATH" || loader_override(name));
        }
        self.unverified_flags |= config
            .get("build")
            .and_then(|build| build.get("rustflags"))
            .is_some_and(config_linker_flags);
        if let Some(targets) = config.get("target").and_then(toml::Value::as_table) {
            for target in targets.values() {
                self.unverified_flags |= target.get("rustflags").is_some_and(config_linker_flags);
                if let Some(linker) = target.get("linker") {
                    let base = binding
                        .requested
                        .parent()
                        .and_then(Path::parent)
                        .ok_or_else(unreadable)?;
                    self.add_program(base, linker.as_str().ok_or_else(unreadable)?)?;
                }
            }
        }
        self.configs.push(binding);
        Ok(())
    }

    fn add_program(&mut self, base: &Path, program: &str) -> Result<(), Unkeyable> {
        if program.is_empty() {
            return Err(unreadable());
        }
        let program = if program.contains('/') {
            base.join(program)
                .into_os_string()
                .into_string()
                .map_err(|_| unreadable())?
        } else {
            program.to_owned()
        };
        self.programs.insert(program);
        Ok(())
    }

    pub(in super::super) fn has_linkers(&self) -> bool {
        !self.programs.is_empty()
    }

    pub(in super::super) fn validate(&self) -> Result<(), Unkeyable> {
        if self.unverified_flags || (self.has_linkers() && self.unverified_env) {
            return Err(refusal(
                "Cargo settings can change how the configured linker is found or started",
            ));
        }
        Ok(())
    }

    pub(in super::super) fn inputs(
        &self,
        root: &Path,
        search: &OsStr,
        host_bin: &Path,
        prior: &[InputStamp],
        until: Instant,
    ) -> Result<Vec<InputStamp>, Unkeyable> {
        let root = root.canonicalize().map_err(|_| unreadable())?;
        // rustc puts its host tools before Cargo's PATH, with an extra directory
        // when it links in self-contained mode.
        let normal: Vec<_> = [host_bin.to_owned()]
            .into_iter()
            .chain(std::env::split_paths(search))
            .collect();
        let mut self_contained = normal.clone();
        self_contained.insert(1, host_bin.join("self-contained"));
        let mut inventory = Inventory {
            root: &root,
            searches: [&normal, &self_contained],
            prior,
            until,
            stamps: BTreeMap::new(),
        };
        for config in &self.configs {
            inventory.record(config.clone(), InputKind::NativeContent)?;
        }
        for program in &self.programs {
            inventory.named_program(program, 0)?;
        }
        Ok(inventory.stamps.into_values().collect())
    }
}

fn loader_override(name: &str) -> bool {
    matches!(
        name,
        "BASH_ENV"
            | "ENV"
            | "LD_PRELOAD"
            | "LD_AUDIT"
            | "LD_LIBRARY_PATH"
            | "GCC_EXEC_PREFIX"
            | "COMPILER_PATH"
            | "LIBRARY_PATH"
    ) || name.starts_with("BASH_FUNC_")
}

fn rustflags(name: &str) -> bool {
    matches!(
        name,
        "RUSTFLAGS" | "CARGO_ENCODED_RUSTFLAGS" | "CARGO_BUILD_RUSTFLAGS"
    ) || name.starts_with("CARGO_TARGET_") && name.ends_with("_RUSTFLAGS")
}

fn linker_flags(flags: &str) -> bool {
    flags
        .split(|c: char| c.is_ascii_whitespace() || c == '\u{1f}')
        .any(|field| {
            let option = field
                .strip_prefix("-C")
                .or_else(|| field.strip_prefix("--codegen="))
                .unwrap_or(field);
            option.starts_with("linker=")
                || option.starts_with("link-arg")
                || option.starts_with("linker-flavor")
                || option.starts_with("linker-features")
                || option.starts_with("link-self-contained")
                || field.starts_with("--sysroot")
                || field.starts_with('@')
        })
}

fn config_linker_flags(value: &toml::Value) -> bool {
    match value {
        toml::Value::String(flags) => linker_flags(flags),
        toml::Value::Array(flags) => flags.iter().any(config_linker_flags),
        _ => true,
    }
}
