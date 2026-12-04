//! Bind the native launch environment, including non-UTF-8 names and values.

use super::normalized;
use fastgate_lint::Ctx;
use fastgate_tree::Value;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::Command;

pub(super) type Variables = BTreeMap<OsString, OsString>;

pub(super) fn binding(
    command: &Command,
    inherited: &Variables,
    ctx: Ctx<'_>,
    cargo_build: bool,
) -> Value {
    let mut vars = effective(command, inherited);
    if cargo_build {
        for name in ["CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"] {
            // Clippy sets both to its checkout-local build directory. The native facts bind
            // the owner of that directory while the walk has no causal artifact proof.
            vars.insert(name.into(), OsString::new());
        }
    }
    let temp = queue_temp(&vars);
    let threads = ctx.threads.to_string();
    Value::List(
        vars.iter()
            .flat_map(|(name, value)| {
                let key = name.to_str().unwrap_or_default();
                let projection = Projection {
                    temp,
                    threads: &threads,
                    cargo_build,
                };
                let explicit = command.get_envs().any(|(setting, _)| setting == name);
                [
                    name.as_bytes().to_vec(),
                    projection.value(key, value, ctx, explicit),
                ]
            })
            .collect(),
    )
}

fn effective(command: &Command, inherited: &Variables) -> Variables {
    let mut vars = inherited.clone();
    // The startup shell unsets INVOCATION_ID and sets its own last command in `_`.
    vars.remove(OsStr::new("INVOCATION_ID"));
    vars.remove(OsStr::new("_"));
    for (name, value) in command.get_envs() {
        if let Some(value) = value {
            vars.insert(name.into(), value.into());
        } else {
            vars.remove(name);
        }
    }
    vars
}

fn queue_temp(vars: &Variables) -> bool {
    let (Some(control), Some(temp)) = (
        vars.get(OsStr::new("FG_TEMP_CONTROL")),
        vars.get(OsStr::new("TMPDIR")),
    ) else {
        return false;
    };
    let control = Path::new(control);
    control.is_absolute()
        && control
            .file_name()
            .is_some_and(|name| name.as_bytes().starts_with(b"run-"))
        && control.join("data") == Path::new(temp)
}

struct Projection<'a> {
    temp: bool,
    threads: &'a str,
    cargo_build: bool,
}

impl Projection<'_> {
    fn value(&self, name: &str, value: &OsStr, ctx: Ctx<'_>, explicit: bool) -> Vec<u8> {
        if self.cargo_build && matches!(name, "CARGO_TARGET_DIR" | "CARGO_BUILD_BUILD_DIR") {
            return vec![2];
        }
        if !explicit && self.queue_resource(name, value) {
            // Grant widths, lease IDs and a lease's scratch spelling vary across otherwise
            // equal runs. This projection applies only inside the verified native scope.
            return vec![3];
        }
        if matches!(
            name,
            "PATH"
                | "PYTHONPATH"
                | "NODE_PATH"
                | "LD_LIBRARY_PATH"
                | "LIBRARY_PATH"
                | "PKG_CONFIG_PATH"
        ) {
            return path_list(value, ctx.root);
        }
        normalized(value, ctx.root)
    }

    fn queue_resource(&self, name: &str, value: &OsStr) -> bool {
        matches!(
            name,
            fastgate_queue::LEASE_ENV | fastgate_queue::THREADS_ENV | fastgate_queue::MEMORY_ENV
        ) || (self.temp && matches!(name, "FG_TEMP_CONTROL" | "TMPDIR"))
            || (fastgate_queue::TOOL_WIDTH_ENV_NAMES.contains(&name) && value == self.threads)
    }
}

fn path_list(value: &OsStr, root: &Path) -> Vec<u8> {
    let mut bound = vec![4];
    for path in std::env::split_paths(value) {
        let part = normalized(path.as_os_str(), root);
        bound.extend((part.len() as u64).to_le_bytes());
        bound.extend(part);
    }
    bound
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_lint::{Control, Mode};
    use std::time::Duration;

    #[test]
    fn a_tool_override_equal_to_the_grant_still_binds_its_value() {
        let inherited = [("CARGO_BUILD_JOBS".into(), "4".into())].into();
        let ordinary = Command::new("cargo");
        let mut explicit = Command::new("cargo");
        explicit.env("CARGO_BUILD_JOBS", "4");
        let ctx = Ctx {
            root: Path::new("/checkout"),
            project_files: &[],
            tracked_files: &[],
            mode: Mode::Check,
            threads: 4,
            limit: Duration::from_secs(1),
            control: Control::default(),
        };
        assert_ne!(
            binding(&ordinary, &inherited, ctx, true),
            binding(&explicit, &inherited, ctx, true)
        );
    }

    #[test]
    fn explicit_tool_environment_wins_over_inherited_values() {
        let mut command = Command::new("oxlint");
        command.env("FLAG", "fixed").env_remove("HIDDEN");
        let vars = [
            ("FLAG".into(), "ambient".into()),
            ("HIDDEN".into(), "secret".into()),
        ]
        .into();
        assert_eq!(
            effective(&command, &vars),
            [("FLAG".into(), "fixed".into())].into()
        );
    }

    #[test]
    fn clippy_tree_binding_uses_the_explicit_incremental_mode() {
        let ctx = Ctx {
            root: Path::new("/checkout"),
            project_files: &[],
            tracked_files: &[],
            mode: Mode::Check,
            threads: 4,
            limit: Duration::from_secs(1),
            control: Control::default(),
        };
        let inherited = [("CARGO_INCREMENTAL".into(), "1".into())].into();
        let plain = Command::new("cargo");
        let mut recorded = Command::new("cargo");
        recorded.env("CARGO_INCREMENTAL", "0");

        let bound = binding(&recorded, &inherited, ctx, true);
        assert_eq!(bound, binding(&recorded, &Variables::new(), ctx, true));
        assert_ne!(bound, binding(&plain, &inherited, ctx, true));
    }

    #[test]
    fn missing_differs_from_empty_but_checkout_path_lists_are_portable() {
        let command = Command::new("oxlint");
        let ctx = |root| Ctx {
            root,
            project_files: &[],
            tracked_files: &[],
            mode: Mode::Check,
            threads: 1,
            limit: Duration::from_secs(1),
            control: Control::default(),
        };
        let bind =
            |root, path| binding(&command, &[("PATH".into(), path)].into(), ctx(root), false);
        let first = Path::new("/first");
        let second = Path::new("/second");
        assert_eq!(
            bind(first, "/bin:/first/tools:".into()),
            bind(second, "/bin:/second/tools:".into())
        );
        assert_ne!(
            bind(first, "".into()),
            binding(&command, &Variables::new(), ctx(first), false)
        );
    }
}
