//! Bind the values visible to a whole command without keying the spelling of its scratch.

use super::normalized;
use fastgate_tree::Value;
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::Path,
};

pub(super) type Variables = BTreeMap<OsString, OsString>;

pub(super) fn effective(
    ambient: &[(OsString, OsString)],
    configured: &BTreeMap<String, String>,
    junit: bool,
) -> Variables {
    // The guarded launcher installs lease widths after admission. A configured width variable
    // can override that grant, so keep explicit values. Named slots are part of the environment.
    let mut vars: Variables = ambient
        .iter()
        .filter(|(name, _)| !replaced_at_launch(name))
        .cloned()
        .collect();
    vars.extend(
        configured
            .iter()
            .map(|(name, value)| (name.into(), value.into())),
    );
    // The runner supplies both through invocation-owned scratch.
    vars.remove(OsStr::new("FASTGATE_RUN_DIR"));
    if junit {
        vars.remove(OsStr::new(fastgate_run::command::JUNIT_ENV));
    }
    vars
}

fn replaced_at_launch(name: &OsStr) -> bool {
    let name = name.to_str().unwrap_or_default();
    matches!(name, "INVOCATION_ID" | "_")
        || (name != fastgate_queue::SLOTS_ENV && fastgate_queue::LEASE_ENV_NAMES.contains(&name))
}

pub(super) fn binding(vars: &Variables, root: &Path, path_independent: bool) -> Value {
    Value::List(
        vars.iter()
            .flat_map(|(name, value)| {
                let bound = match name.to_str() {
                    Some("TMPDIR") if path_independent => vec![3],
                    Some(
                        "PATH" | "PYTHONPATH" | "NODE_PATH" | "LD_LIBRARY_PATH" | "LIBRARY_PATH"
                        | "PKG_CONFIG_PATH",
                    ) => path_list(value, root),
                    _ => normalized(value, root),
                };
                [name.as_bytes().to_vec(), bound]
            })
            .collect(),
    )
}

fn path_list(value: &OsStr, root: &Path) -> Vec<u8> {
    let mut out = vec![2];
    for part in std::env::split_paths(value) {
        let bound = normalized(part.as_os_str(), root);
        out.extend((bound.len() as u64).to_le_bytes());
        out.extend(bound);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_keeps_configured_resources_and_inherited_slots() {
        let ambient = [
            (fastgate_queue::THREADS_ENV.into(), "32".into()),
            (fastgate_queue::SLOTS_ENV.into(), "postgres=1".into()),
            ("CARGO_BUILD_JOBS".into(), "32".into()),
            ("FASTGATE_RUN_DIR".into(), "/old/scratch".into()),
            (
                fastgate_run::command::JUNIT_ENV.into(),
                "/old/junit.xml".into(),
            ),
        ];
        let configured = [("CARGO_BUILD_JOBS".into(), "2".into())].into();
        let env = effective(&ambient, &configured, true);
        assert_eq!(
            env,
            [
                ("CARGO_BUILD_JOBS".into(), "2".into()),
                (fastgate_queue::SLOTS_ENV.into(), "postgres=1".into()),
            ]
            .into()
        );
    }

    #[test]
    fn path_binding_distinguishes_unset_empty_and_a_portable_checkout_path() {
        let lookup = |root: &str, path: &str| {
            binding(
                &[("PATH".into(), path.into())].into(),
                Path::new(root),
                false,
            )
        };
        assert_eq!(
            lookup("/one", "/bin:/one/bin:"),
            lookup("/two", "/bin:/two/bin:")
        );
        assert_ne!(
            lookup("/one", ""),
            binding(&Variables::new(), Path::new("/one"), false)
        );
        assert_ne!(lookup("/one", "/one/bin:"), lookup("/one", "/one/bin"));
    }
}
