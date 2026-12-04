//! Preserve Fastgate's presubmit until the active pin can load its declaration.

use super::fault;
use fastgate_config::keys::target::{PresubmitDef, PresubmitMode};
use fastgate_config::{Loaded, Run, RunKind, de::Sourced};
use fastgate_diag::Result;
use fastgate_select::{Rung, SelectionKind};
use std::path::Path;

pub(super) const TARGET: &str = "fastgate";
pub(super) const CASES: &str = "apps/fastgate/presubmit-smoke.cases";

// Remove this fallback when the repo declares its smoke policy.
pub(super) fn fastgate_migration_fallback(loaded: &Loaded) -> Result<Option<PresubmitDef>> {
    if loaded
        .project
        .target
        .get(TARGET)
        .is_some_and(|target| target.value.presubmit.is_some())
        || !loaded
            .root
            .join("apps/fastgate/crates/cli/Cargo.toml")
            .is_file()
    {
        return Ok(None);
    }
    let automatic = loaded
        .config
        .model
        .targets
        .get(TARGET)
        .is_some_and(|target| {
            target.rung == Rung::Test && target.selection != SelectionKind::OptIn
        });
    let run = loaded.config.runs.get(TARGET).filter(|_| automatic);
    if !run.is_some_and(|run| original_workspace(run, &loaded.root.join("apps/fastgate"))) {
        return Err(fault(
            "presubmit requires the unfiltered native fastgate workspace",
        ));
    }
    Ok(Some(PresubmitDef {
        smoke: Sourced {
            key: format!("target.{TARGET}.presubmit.smoke"),
            ..Sourced::default_value(CASES.to_owned())
        },
        mode: Some(PresubmitMode::ChangedMembers),
        full_paths: None,
        heavy_binaries: Some(
            ["fastgate::bin/fastgate", "fastgate::integration"]
                .map(str::to_owned)
                .into(),
        ),
    }))
}

fn original_workspace(run: &Run, workspace: &Path) -> bool {
    let RunKind::Nextest(settings) = &run.kind else {
        return false;
    };
    run.wrap.is_empty()
        && run.env.is_empty()
        && run.needs.is_empty()
        && run.cwd.as_deref() == Some(workspace)
        && settings.embedded
        && settings.filter.is_none()
        && Path::new(&settings.build.manifest) == workspace.join("Cargo.toml")
        && settings.build.packages.is_empty()
        && settings.build.features.is_empty()
        && settings.build.profile.is_none()
        && settings.build.target_dir.is_none()
        && settings.build.targets.is_default()
        && settings.run_ignored == Default::default()
}
