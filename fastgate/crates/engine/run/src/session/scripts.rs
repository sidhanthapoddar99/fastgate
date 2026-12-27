//! A separate Cargo call before an ordinary target can be skipped.
use super::{
    Request,
    target::{In, Part, context, launcher},
};
use crate::contract::{Schedule, ToolReplay};
use fastgate_exec::process::Retire;
use fastgate_workspace::config::RunKind;

/// A proof only runs in an admitted lane. Give it its own log and folder
/// so a miss can still start the ordinary target.
pub(super) fn check(req: &Request<'_>, t: &In<'_>) -> Option<([u8; 32], [u8; 32])> {
    use fastgate_workspace::git::routing::Routing;
    if !matches!(t.run.kind, RunKind::Rust(_))
        || t.filter.is_some()
        || t.part.is_some()
        || req.config.has_prerequisites(t.name)
        || req.scoped.contains_key(t.name)
        || t.unfunded(req).is_some()
    {
        return None;
    }
    let placement = req.languages.placement(req.root, t.run, req.build_cache);
    if !matches!(placement, crate::placement::Placement::Lane(_)) {
        return None;
    }
    let state = Routing::of(req.root)?.state;
    let dir = t.dir.claim_child(&format!(".scripts-{}", t.index)).ok()?;
    // This whole target has no real parts. Use a separate part slice so
    // a subsequent full build never collides with the retiring proof slice.
    let job = In {
        dir: &dir,
        part: Some(Part {
            parent: t.name,
            index: 0,
        }),
        ..*t
    };
    let env = t.launch_env(req, ToolReplay::Allow).ok()?;
    let runner = req.languages.of(t.run)?.runner(t.run, Schedule::Full)?;
    let (folder, launcher) = launcher(req, &job, "cargo.log", env, None).ok()?;
    let ctx = context(req, t, &folder, &launcher, &placement, t.case_width(req));
    let digest = runner.script_output(&ctx);
    let end = launcher.finish();
    if end.retire != Retire::Clean
        || !end.faults.is_empty()
        || end.left.is_some()
        || Routing::of(req.root)?.state != state
    {
        return None;
    }
    Some((digest?, state))
}
