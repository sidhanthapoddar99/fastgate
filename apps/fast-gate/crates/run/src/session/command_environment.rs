use fast_gate_config::{Config, Run, RunKind};
use std::{collections::BTreeMap, io, path::Path};

/// The same target-declared environment on ordinary, bypass and sealed command routes.
pub struct CommandEnvironment<'a> {
    run: &'a Run,
    names: &'a [String],
}

impl<'a> CommandEnvironment<'a> {
    pub fn for_target(config: &'a Config, target: &str, root: &Path) -> Option<Self> {
        if !config.deterministic_apart_from_traced_inputs || config.result_cache_clock_ttl.is_none()
        {
            return None;
        }
        let run = config.runs.get(target)?;
        let RunKind::Command {
            argv, junit: false, ..
        } = &run.kind
        else {
            return None;
        };
        if run.budget.is_some()
            || !run.wrap.is_empty()
            || !run.needs.is_empty()
            || run.cwd.as_deref().is_some_and(|cwd| cwd != root)
            || !argv.first()?.starts_with("./")
        {
            return None;
        }
        Some(Self {
            run,
            names: config.strict_target_environments.get(target)?,
        })
    }

    /// Resolve generated values only for names the target explicitly requests.
    pub(super) fn values(
        &self,
        generated: impl Fn(&str) -> Option<String>,
    ) -> io::Result<BTreeMap<String, String>> {
        let mut values = self.run.env.clone();
        for name in self.names {
            if let Some(value) = generated(name) {
                values.insert(name.clone(), value);
            } else if !values.contains_key(name)
                && !generated_name(name)
                && let Some(value) = std::env::var_os(name)
            {
                let value = value.into_string().map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "the declared environment variable {name} cannot be carried as text"
                        ),
                    )
                })?;
                values.insert(name.clone(), value);
            }
        }
        Ok(values)
    }

    pub fn stable(&self) -> Option<BTreeMap<String, String>> {
        let varies = |name: &str| {
            matches!(name, "TMPDIR" | "FG_TEMP_CONTROL")
                || fast_gate_queue::LEASE_ENV_NAMES.contains(&name)
                || super::observation::unsafe_in_guard(name)
        };
        if self.names.iter().any(|name| generated_name(name))
            || self
                .names
                .iter()
                .chain(self.run.env.keys())
                .any(|name| varies(name))
        {
            return None;
        }
        self.values(|_| None).ok()
    }
}

fn generated_name(name: &str) -> bool {
    matches!(
        name,
        "FASTGATE_RUN_DIR"
            | "FASTGATE_SLICE"
            | "FASTGATE_OUTPUT_GENERATION"
            | "FASTGATE_LOCAL_RUN_DIR"
    ) || fast_gate_queue::LEASE_ENV_NAMES.contains(&name)
}
