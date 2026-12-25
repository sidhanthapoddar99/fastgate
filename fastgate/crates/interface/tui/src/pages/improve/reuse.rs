//! What can make a target reuse its passes: one that its settings run every time says so in one
//! line, which a person can take out.

use crate::catalogue::without_line;
use crate::copy::quote;
use crate::cx::Cx;
use crate::pages::lists::facts::{Fact, Group};
use crate::theme::Role;

/// How to let this target of this project reuse its passes. Nothing where its settings are not in
/// view, or do not forbid it.
pub(super) fn way(cx: &Cx<'_>, project: &str, target: &str) -> Option<Group> {
    let here = cx.facts.here.as_deref() == Some(project);
    let config = cx.config().ok().filter(|_| here)?;
    let key = format!("{target}.reuse");
    let row = config.rows.iter().find(|row| row.key == key)?;
    if row.value != "false" {
        return None;
    }
    // The row names the column too, which nobody needs.
    let place = cx.facts.names.path(without_line(&row.source));
    Some(vec![
        Fact::new("Set so", format!("reuse: false in {place}")),
        Fact::new(
            "One way",
            "Delete that line. Then only a change of what its tests read runs them again.",
        ),
        Fact::new("Careful", CAREFUL).colour(Role::Warn),
        Fact::new("Try it with", try_it(target)),
    ])
}

const CAREFUL: &str = "Something outside the project, such as a server, can change what the tests \
                       give, and fastgate does not see it. The command under this skips nothing: \
                       without the line, run it after real changes over some days, and see whether \
                       its \"agreement\" holds.";

fn try_it(target: &str) -> String {
    format!("fastgate run --cache-shadow --json {}", quote(target))
}
