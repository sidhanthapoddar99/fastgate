//! Reconstruct the Cargo and rustup settings that the test worker will inherit.

mod linker;

use fastgate_cache::{Unkeyable, declared};
use fastgate_observe::{forbidden, ordinary::InputStamp};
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

#[derive(Default)]
pub(super) struct Files {
    pub(super) paths: Vec<PathBuf>,
    pub(super) linker: Vec<InputStamp>,
}

impl RustInputs {
    pub(super) fn files(
        &self,
        root: &Path,
        cwd: &Path,
        prior: &[InputStamp],
        until: Instant,
    ) -> Result<Files, Unkeyable> {
        let (mut paths, settings) = self.configs(cwd)?;
        settings.validate()?;
        if let Some(manifest) = &self.nextest_manifest {
            let path = fastgate_run::nextest::check::config_path(root, manifest)
                .map_err(|_| refusal("the workspace's nextest settings could not be resolved"))?;
            paths.push(path);
        }
        let search = declared::search(&self.environment);
        let mut linker = Vec::new();
        for name in ["cargo", "rustc"]
            .into_iter()
            .chain(self.external_nextest.then_some("cargo-nextest"))
        {
            let program = executable(cwd, &search, name)?;
            let resolved = self.resolve(cwd, &program, name, until)?;
            if name == "rustc" && settings.has_linkers() {
                let host_bin = self.host_bin(cwd, &resolved, until)?;
                linker = settings.inputs(root, &search, &host_bin, prior, until)?;
            }
            paths.extend([program, resolved]);
        }
        Ok(Files { paths, linker })
    }

    fn configs(&self, cwd: &Path) -> Result<(Vec<PathBuf>, linker::Settings), Unkeyable> {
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
            ) || key.starts_with("CARGO_TARGET_") && key.ends_with("_RUNNER")
        }) {
            return Err(refusal(
                "the Rust compiler or runner has a custom executable override",
            ));
        }
        let locations = self.config_locations(cwd)?;
        let mut paths = locations.toolchains;
        let mut settings = linker::Settings::new(cwd, &self.environment)?;
        for dir in cwd
            .ancestors()
            .map(|dir| dir.join(".cargo"))
            .chain([locations.cargo])
        {
            for name in ["config", "config.toml"] {
                let path = dir.join(name);
                if let Some((config, binding)) = validate_config(&path)? {
                    settings.add_config(binding, &config)?;
                }
                paths.push(path);
            }
        }
        Ok((paths, settings))
    }

    fn host_bin(&self, cwd: &Path, rustc: &Path, until: Instant) -> Result<PathBuf, Unkeyable> {
        let why = || refusal("the Cargo linker's Rust sysroot could not be verified");
        let mut command = Command::new(rustc);
        command.args(["--print", "target-libdir"]);
        command
            .current_dir(cwd)
            .env_clear()
            .envs(self.environment.iter().cloned());
        let output = fastgate_process::process::capture::capture_case(
            command,
            until,
            std::time::Duration::from_millis(150),
            fastgate_process::process::capture::ByteBudget::new(8192),
        )
        .map_err(|_| why())?;
        let lib = Path::new(
            std::str::from_utf8(&output.stdout)
                .map_err(|_| why())?
                .trim(),
        );
        if output.leaked || !output.status.success() || !lib.is_absolute() || forbidden(lib) {
            return Err(why());
        }
        let bin = lib.parent().ok_or_else(why)?.join("bin");
        Ok(bin)
    }

    fn config_locations(&self, cwd: &Path) -> Result<ConfigLocations, Unkeyable> {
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
        let mut toolchains = vec![rustup.join("settings.toml")];
        for dir in cwd.ancestors() {
            toolchains.extend([dir.join("rust-toolchain"), dir.join("rust-toolchain.toml")]);
        }
        Ok(ConfigLocations { cargo, toolchains })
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
        let resolved = fastgate_process::process::capture::capture_case(
            command,
            until,
            std::time::Duration::from_millis(150),
            fastgate_process::process::capture::ByteBudget::new(8192),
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

struct ConfigLocations {
    cargo: PathBuf,
    toolchains: Vec<PathBuf>,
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

fn validate_config(path: &Path) -> Result<Option<(toml::Value, linker::Binding)>, Unkeyable> {
    const MAX_CONFIG: u64 = 1024 * 1024;
    let Some(binding) = linker::Binding::optional(path)? else {
        return Ok(None);
    };
    let mut data = String::new();
    binding
        .open()?
        .take(MAX_CONFIG + 1)
        .read_to_string(&mut data)
        .map_err(|_| refusal("a Cargo settings file could not be read"))?;
    if data.len() as u64 > MAX_CONFIG {
        return Err(refusal(
            "a Cargo settings file exceeds the input check limit",
        ));
    }
    binding.verify()?;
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
                    .any(|target| target.get("runner").is_some())
            })
    {
        return Err(refusal(
            "Cargo settings refer to an unverified compiler, runner or include",
        ));
    }
    Ok(Some((parsed, binding)))
}

fn refusal(why: &str) -> Unkeyable {
    Unkeyable(why.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_config_executable_overrides_still_refuse() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("config.toml");
        for config in [
            "include = ['extra.toml']",
            "[build]\nrustc-wrapper = 'wrapper'",
            "[build]\nrustc-workspace-wrapper = 'wrapper'",
            "[target.'cfg(unix)']\nrunner = 'runner'",
        ] {
            std::fs::write(&path, config).unwrap();
            assert!(validate_config(&path).is_err(), "{config}");
        }
    }

    #[test]
    fn rustflags_cannot_supply_an_untracked_linker() {
        for value in [
            "--codegen=linker=custom",
            "--codegen linker=custom",
            "@flags",
        ] {
            let options = [(OsString::from("RUSTFLAGS"), OsString::from(value))];
            let settings = linker::Settings::new(Path::new("/"), &options).unwrap();
            assert!(settings.validate().is_err(), "{value}");
        }
    }
}
