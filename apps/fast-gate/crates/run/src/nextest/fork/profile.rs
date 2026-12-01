//! Hand the guarded runner the same checked project config and limits as external nextest.

use super::super::{Pass, args};
use crate::folder::Folder;
use nextest_runner::Utf8Path;
use nextest_runner::config::core::{
    NextestConfig, NextestVersionEval, ToolConfigFile, VersionOnlyConfig,
};
use nextest_runner::filtering::ParseContext;
use nextest_runner::runner::VersionEnvVars;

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
    let tool: ToolConfigFile = format!("fast-gate:{tool}")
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
