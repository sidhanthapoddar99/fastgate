//! Reconstruct the Cargo and rustup settings that the test worker will inherit.

use fast_gate_cache::{Unkeyable, declared};
use fast_gate_observe::forbidden;
use std::{
    ffi::{OsStr, OsString},
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(Clone)]
pub(in crate::commands::run) struct RustInputs {
    pub environment: Vec<(OsString, OsString)>,
    pub external_nextest: bool,
    pub nextest_manifest: Option<String>,
}

impl RustInputs {
    pub(super) fn paths(
        &self,
        root: &Path,
        cwd: &Path,
        until: Instant,
    ) -> Result<Vec<PathBuf>, Unkeyable> {
        let mut paths = self.configs(cwd)?;
        if let Some(manifest) = &self.nextest_manifest {
            let path = fast_gate_run::nextest::check::config_path(root, manifest)
                .map_err(|_| refusal("the workspace's nextest settings could not be resolved"))?;
            paths.push(path);
        }
        let search = declared::search(&self.environment);
        for name in ["cargo", "rustc"]
            .into_iter()
            .chain(self.external_nextest.then_some("cargo-nextest"))
        {
            let program = executable(cwd, &search, name)?;
            let resolved = self.resolve(cwd, &program, name, until)?;
            paths.extend([program, resolved]);
        }
        Ok(paths)
    }

    fn configs(&self, cwd: &Path) -> Result<Vec<PathBuf>, Unkeyable> {
        if self.environment.iter().any(|(name, _)| {
            let key = name.to_string_lossy();
            matches!(
                key.as_ref(),
                "RUSTC"
                    | "RUSTC_WRAPPER"
                    | "RUSTC_WORKSPACE_WRAPPER"
                    | "CARGO_BUILD_RUSTC"
                    | "CARGO_BUILD_RUSTC_WRAPPER"
                    | "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"
            ) || key.starts_with("CARGO_TARGET_")
                && (key.ends_with("_RUNNER") || key.ends_with("_LINKER"))
        }) {
            return Err(refusal(
                "the Rust compiler or runner has a custom executable override",
            ));
        }
        let home = self
            .env("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| refusal("Cargo's home could not be resolved"))?;
        let cargo = self
            .env("CARGO_HOME")
            .map_or_else(|| home.join(".cargo"), |value| cwd.join(value));
        let rustup = self
            .env("RUSTUP_HOME")
            .map_or_else(|| home.join(".rustup"), |value| cwd.join(value));
        let mut paths = vec![rustup.join("settings.toml")];
        for dir in cwd.ancestors() {
            paths.extend([dir.join("rust-toolchain"), dir.join("rust-toolchain.toml")]);
        }
        for dir in cwd.ancestors().map(|dir| dir.join(".cargo")).chain([cargo]) {
            for name in ["config", "config.toml"] {
                let path = dir.join(name);
                validate_config(&path)?;
                paths.push(path);
            }
        }
        Ok(paths)
    }

    fn env(&self, key: &str) -> Option<&OsStr> {
        self.environment
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_os_str())
            .filter(|value| !value.is_empty())
    }

    fn resolve(
        &self,
        cwd: &Path,
        program: &Path,
        name: &str,
        until: Instant,
    ) -> Result<PathBuf, Unkeyable> {
        let real = program
            .canonicalize()
            .map_err(|_| refusal("the Rust tool path could not be resolved"))?;
        if forbidden(&real) {
            return Err(refusal("the Rust tool resolves to a private path"));
        }
        let search = declared::search(&self.environment);
        let rustup = matches!(name, "cargo" | "rustc")
            && (real.file_name() == Some(OsStr::new("rustup"))
                || executable(cwd, &search, "rustup")
                    .is_ok_and(|rustup| same_file(&real, &rustup)));
        if !rustup && real.file_name() != Some(OsStr::new("mise")) {
            if name == "rustc" {
                return Err(refusal("the compiler launcher has no verified toolchain"));
            }
            return Ok(real);
        }
        require_native_tool(&real)?;
        let mut command = Command::new(&real);
        command.args(["which", name]);
        command
            .current_dir(cwd)
            .env_clear()
            .envs(self.environment.iter().cloned());
        let resolved = fast_gate_process::process::capture::capture_case(
            command,
            until,
            std::time::Duration::from_millis(150),
            fast_gate_process::process::capture::ByteBudget::new(8192),
        )
        .map_err(|_| refusal("the selected Rust tool could not be resolved"))?;
        let path = std::str::from_utf8(&resolved.stdout)
            .ok()
            .map(str::trim)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && !forbidden(path))
            .filter(|path| path.canonicalize().is_ok_and(|path| !forbidden(&path)))
            .filter(|path| path.is_file())
            .ok_or_else(|| refusal("the selected Rust tool could not be resolved"))?;
        if resolved.leaked || !resolved.status.success() {
            return Err(refusal("the selected Rust tool could not be resolved"));
        }
        require_native_tool(&path)?;
        Ok(path)
    }
}

fn require_native_tool(path: &Path) -> Result<(), Unkeyable> {
    let mut magic = [0; 4];
    let native = std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .is_ok()
        && &magic == b"\x7fELF";
    if !native {
        return Err(refusal("the selected Rust tool is an opaque launcher"));
    }
    Ok(())
}

fn executable(cwd: &Path, search: &OsStr, name: &str) -> Result<PathBuf, Unkeyable> {
    std::env::split_paths(search)
        .map(|dir| cwd.join(dir).join(name))
        .filter(|path| !forbidden(path))
        .find(|path| {
            path.metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
        .ok_or_else(|| refusal("a Rust tool could not be found on the target PATH"))
}

fn same_file(a: &Path, b: &Path) -> bool {
    a.metadata()
        .and_then(|a| {
            b.metadata()
                .map(|b| (a.dev(), a.ino()) == (b.dev(), b.ino()))
        })
        .unwrap_or(false)
}

fn validate_config(path: &Path) -> Result<(), Unkeyable> {
    if forbidden(path) {
        return Err(refusal("Cargo settings resolve to a private path"));
    }
    let real = match path.canonicalize() {
        Ok(real) if !forbidden(&real) && !forbidden(path) => real,
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        _ => return Err(refusal("a Cargo settings file could not be verified")),
    };
    let data = std::fs::read_to_string(real)
        .map_err(|_| refusal("a Cargo settings file could not be read"))?;
    let parsed: toml::Value =
        toml::from_str(&data).map_err(|_| refusal("a Cargo settings file could not be parsed"))?;
    if parsed.get("include").is_some()
        || ["rustc", "rustc-wrapper", "rustc-workspace-wrapper"]
            .iter()
            .any(|key| parsed.get("build").and_then(|v| v.get(*key)).is_some())
        || parsed
            .get("target")
            .and_then(toml::Value::as_table)
            .is_some_and(|targets| {
                targets
                    .values()
                    .any(|target| target.get("runner").is_some() || target.get("linker").is_some())
            })
    {
        return Err(refusal(
            "Cargo settings refer to an unverified compiler, runner or include",
        ));
    }
    Ok(())
}

fn refusal(why: &str) -> Unkeyable {
    Unkeyable(why.into())
}
