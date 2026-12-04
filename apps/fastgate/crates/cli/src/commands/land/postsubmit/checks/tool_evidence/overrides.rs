//! Bind the tool configuration applied when the scheduler launches a target or its preparation.

use super::{field, tool_path};
use fastgate_config::Loaded;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

pub(in crate::commands::land::postsubmit::checks) fn runner_environment(
    loaded: &Loaded,
) -> [u8; 32] {
    let mut digest = Sha256::new();
    let config = &loaded.config;
    for target in crate::runview::automatic_tests(loaded) {
        for name in config.execution_names(target) {
            let run = &config.runs[name];
            bind(
                &mut digest,
                &loaded.root,
                [target, "run", name],
                &run.env,
                &run.wrap,
                run.cwd.as_deref(),
            );
            for name in &run.needs {
                let step = &config.steps[name];
                bind(
                    &mut digest,
                    &loaded.root,
                    [target, "prepare", name],
                    &step.env,
                    &step.wrap,
                    None,
                );
            }
        }
    }
    digest.finalize().into()
}

fn bind(
    digest: &mut Sha256,
    root: &Path,
    scope: [&str; 3],
    env: &BTreeMap<String, String>,
    wrap: &[String],
    cwd: Option<&Path>,
) {
    let selectors = env.iter().filter(|(key, _)| tool_selector(key));
    let count = selectors.clone().count();
    if count == 0 && wrap.is_empty() {
        return;
    }
    for entry in scope {
        field(digest, entry.as_bytes());
    }
    digest.update(count.to_le_bytes());
    for (key, value) in selectors {
        field(digest, key.as_bytes());
        if key == "PATH" {
            let paths = std::env::split_paths(value).collect::<Vec<_>>();
            digest.update(paths.len().to_le_bytes());
            for path in paths {
                tool_path(digest, root, &path);
            }
        } else {
            tool_path(digest, root, Path::new(value));
        }
    }
    digest.update(wrap.len().to_le_bytes());
    for word in wrap {
        tool_path(digest, root, Path::new(word));
    }
    digest.update([u8::from(cwd.is_some())]);
    if let Some(cwd) = cwd {
        tool_path(digest, root, cwd);
    }
}

fn tool_selector(key: &str) -> bool {
    matches!(
        key,
        "PATH"
            | "LD_LIBRARY_PATH"
            | "CARGO"
            | "CARGO_HOME"
            | "CARGO_BUILD_RUSTC"
            | "CARGO_BUILD_RUSTDOC"
            | "CARGO_BUILD_RUSTC_WRAPPER"
            | "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"
            | "RUSTUP_HOME"
            | "RUSTUP_TOOLCHAIN"
            | "RUSTC"
            | "RUSTC_WRAPPER"
            | "RUSTC_WORKSPACE_WRAPPER"
            | "RUSTDOC"
            | "GOROOT"
            | "GOTOOLCHAIN"
            | "JAVA_HOME"
            | "MISE_DATA_DIR"
            | "MISE_CONFIG_DIR"
            | "MISE_ENV"
    )
}
