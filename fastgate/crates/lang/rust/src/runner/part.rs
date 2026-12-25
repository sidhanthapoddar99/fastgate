//! A run that asks for a part of a target: what the whole target declares, and what runs when that
//! part has no test.

use fastgate_run::contract::{Executed, Listing, RunCtx};
use fastgate_workspace::config::{RustBuild, RustShare, RustTest};

/// What `target` declares, when the run asks for a part of that.
pub(super) fn declared<'b>(build: &'b RustBuild, target: &str) -> Option<&'b RustShare> {
    let group = build.group.as_ref()?;
    let mut shares = group.shares.iter().chain(&group.guests);
    let share = shares.find(|share| share.name == target)?;
    (share.packages != build.packages || share.targets != build.targets).then_some(share)
}

/// The whole target, when the run asked for a part of it and `found` no test there. An edit can reach
/// only packages without one. That is no fault of the code, and no test ran that could show it is
/// good, so the target's other tests do.
pub(super) fn whole_instead(
    ctx: &RunCtx<'_>,
    settings: &RustTest,
    found: &Executed,
) -> Option<RustTest> {
    let none = matches!(&found.inventory, Listing::Cases(cases) if cases.is_empty());
    let share =
        declared(&settings.build, ctx.target).filter(|_| none && found.faults.is_empty())?;
    ctx.launcher.note(
        "fastgate: the packages that the change reaches have no test, so the whole target runs",
    );
    let mut whole = settings.clone();
    whole.build.packages.clone_from(&share.packages);
    whole.build.targets.clone_from(&share.targets);
    let group = whole.build.group.take();
    whole.build.group = group.filter(|group| group.is_shared());
    Some(whole)
}
