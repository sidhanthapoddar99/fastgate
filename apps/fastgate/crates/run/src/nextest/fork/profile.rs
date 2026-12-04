//! Hand the guarded runner the same checked project config and limits as external nextest.

use super::super::{Pass, args};
use crate::folder::Folder;
use nextest_runner::Utf8Path;
use nextest_runner::config::core::{
    NextestConfig, NextestVersionEval, ToolConfigFile, VersionOnlyConfig,
};
use nextest_runner::filtering::ParseContext;
use nextest_runner::runner::VersionEnvVars;
use sha2::{Digest, Sha256};

pub(super) const VERSION: &str = "0.9.152";
pub(super) const JUNIT: &str = "fork.junit.xml";
const PROJECT: &str = "fork.project.toml";
const TOOL: &str = "fork.tool.toml";

pub(super) fn write(p: &Pass<'_>, folder: &Folder) -> Result<(), String> {
    folder.replace(PROJECT, p.project.as_deref().unwrap_or_default().as_bytes())?;
    let text = args::tool_config(
        p.ctx.run.budget,
        p.ctx.run.timeout,
        &folder.path().join(JUNIT),
        &[],
    );
    folder.replace(TOOL, text.as_bytes())
}

/// Identify the actually loaded project and tool policy. The private report path is the
/// only per-invocation value in the generated tool file.
pub(super) fn runtime_policy(
    folder: &Folder,
    workspace: &Utf8Path,
    request: &super::wire::Request,
) -> Option<[u8; 32]> {
    let project = folder
        .read_bounded(PROJECT, super::wire::MAX_RECORD)
        .ok()??;
    let tool = folder.read_bounded(TOOL, super::wire::MAX_RECORD).ok()??;
    let tool = without_report_path(std::str::from_utf8(&tool).ok()?)?;
    let scheduler = serde_json::to_vec(&(
        request.case_cap,
        request.fail_fast,
        request.run_ignored,
        &request.config_filter,
    ))
    .ok()?;
    let config = workspace.join(".config/nextest.toml");
    let mut hash = Sha256::new();
    hash.update(b"fastgate Rust verdict policy v1\0");
    for bytes in [
        VERSION.as_bytes(),
        config.as_str().as_bytes(),
        &project,
        tool.as_bytes(),
        &scheduler,
    ] {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    Some(hash.finalize().into())
}

fn without_report_path(tool: &str) -> Option<String> {
    let mut tool: toml::Value = toml::from_str(tool).ok()?;
    tool.get_mut("profile")?
        .get_mut(args::PROFILE)?
        .get_mut("junit")?
        .as_table_mut()?
        .remove("path")?
        .as_str()?;
    toml::to_string(&tool).ok()
}

pub(super) fn load(
    folder: &Folder,
    workspace: &Utf8Path,
    parse: &ParseContext<'_>,
) -> Result<(NextestConfig, VersionEnvVars, Option<String>), String> {
    let project = folder.path().join(PROJECT);
    let project = Utf8Path::from_path(&project).ok_or("the nextest config path is not UTF-8")?;
    let tool_path = folder.path().join(TOOL);
    let tool = tool_path
        .to_str()
        .ok_or("the nextest tool config path is not UTF-8")?;
    let tool: ToolConfigFile = format!("fastgate:{tool}")
        .parse()
        .map_err(|why| format!("{why}"))?;
    let version = VersionOnlyConfig::from_sources(workspace, Some(project), [&tool])
        .map_err(|why| why.to_string())?;
    if let Some(why) = version.experimental().source_errors().next() {
        return Err(why.to_string());
    }
    let current = VERSION.parse().expect("pinned nextest version");
    let constraint = version.nextest_version();
    let warning = match constraint.eval(&current, false) {
        NextestVersionEval::Error { required, .. } => {
            return Err(format!(
                "nextest {required} is required, bundled version is {VERSION}"
            ));
        }
        NextestVersionEval::Warn { recommended, .. } => Some(format!(
            "nextest {recommended} is recommended, bundled version is {VERSION}"
        )),
        _ => None,
    };
    let env = VersionEnvVars {
        current_version: current,
        required_version: constraint.required.version().cloned(),
        recommended_version: constraint.recommended.version().cloned(),
    };
    let config = NextestConfig::from_sources(
        workspace,
        parse,
        Some(project),
        [&tool],
        version.experimental().known(),
    )
    .map_err(|why| why.to_string())?;
    Ok((config, env, warning))
}
