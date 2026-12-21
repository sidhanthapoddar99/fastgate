//! Settings that may differ between the observing worker and the next lookup.
use std::{collections::BTreeMap, path::Path};

/// A path below the checkout can move between slots. An external tool's
/// actual location matters. Keep the two namespaces distinct.
fn location(root: &Path, path: &Path) -> (bool, std::path::PathBuf) {
    match path.strip_prefix(root) {
        Ok(relative) => (true, relative.to_owned()),
        Err(_) => (false, path.to_owned()),
    }
}

pub(crate) fn settings<'a>(
    root: &Path,
    env: &'a BTreeMap<String, String>,
    programs: &[String],
) -> impl serde::Serialize + use<'a> {
    let variables: BTreeMap<_, _> = env
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "TMPDIR" | "PATH"))
        .collect();
    let search = env.get("PATH").map(|s| {
        std::env::split_paths(s)
            .map(|p| location(root, &p))
            .collect::<Vec<_>>()
    });
    let tools: Vec<_> = programs
        .iter()
        .map(|p| location(root, Path::new(p)))
        .collect();
    (variables, search, tools)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resource_credit_survives_queue_scratch_changes() {
        let root = Path::new("/project");
        let mut env: BTreeMap<String, String> = [
            ("TMPDIR".into(), "/queue/worker".into()),
            ("TZ".into(), "UTC".into()),
        ]
        .into();
        let key = serde_json::to_vec(&settings(root, &env, &[])).unwrap();
        env.remove("TMPDIR");
        assert_eq!(key, serde_json::to_vec(&settings(root, &env, &[])).unwrap());
        env.insert("TZ".into(), "GMT".into());
        assert_ne!(key, serde_json::to_vec(&settings(root, &env, &[])).unwrap());
    }

    #[test]
    fn resource_tool_names_follow_the_checkout_but_external_locations_stay_absolute() {
        let key = |root: &str, extra: &str| {
            let path = Path::new(root).join("bin/mail");
            let env = [("PATH".into(), path.parent().unwrap().display().to_string())].into();
            serde_json::to_vec(&settings(
                Path::new(root),
                &env,
                &[path.display().to_string(), extra.into()],
            ))
            .unwrap()
        };
        assert_eq!(key("/one", "/opt/tool"), key("/two", "/opt/tool"));
        assert_ne!(key("/one", "/opt/tool"), key("/two", "/other/tool"));
    }
}
