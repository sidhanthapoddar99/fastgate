//! A run that asks for a part of a target: what the whole target declares, and what a part without a
//! test says.

use fastgate_run::contract::{Executed, Listing};
use fastgate_workspace::config::{RustBuild, RustShare};

/// What `target` declares, when the run asks for a part of that.
pub(super) fn declared<'b>(build: &'b RustBuild, target: &str) -> Option<&'b RustShare> {
    let group = build.group.as_ref()?;
    let mut shares = group.shares.iter().chain(&group.guests);
    let share = shares.find(|share| share.name == target)?;
    (share.packages != build.packages || share.targets != build.targets).then_some(share)
}

/// `found`, with the packages that the run asked for when they are a part of `target` and have no test
/// to run. That is no fault of the code, and their build is all that can show it is good. A whole
/// target without a test stays one that checks nothing.
pub(super) fn reached(build: &RustBuild, target: &str, mut found: Executed) -> Executed {
    let none = matches!(&found.inventory, Listing::Cases(cases) if cases.is_empty());
    if none && declared(build, target).is_some() {
        found.inventory = Listing::Untested(build.packages.clone());
    }
    found
}
