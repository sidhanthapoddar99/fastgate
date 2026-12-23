//! Which of the kept runs an answer is about. Every view takes the same filter.

use fastgate_analytics::commands::Command;
use fastgate_base::starter::Starter;
use serde::Serialize;

/// How many characters the hash at the end of a project's ID has.
const HASH: usize = 12;

/// Each part that is given leaves out the runs it does not fit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Filter {
    /// A project's ID, or its name without the hash at its end.
    pub project: Option<String>,
    /// A worktree's path, or the end of one, such as the name of its folder.
    pub worktree: Option<String>,
    /// A target that the run ran, or whose earlier pass it reused.
    pub target: Option<String>,
    /// What was asked for, such as `run` or `gate`.
    pub command: Option<String>,
    /// How the run ended, as the store's own word.
    pub result: Option<String>,
    /// `agent`, `person`, `ci`, `script` or `unknown`, or the name of an agent.
    pub starter: Option<String>,
    /// The version of fastgate that ran it.
    pub fastgate: Option<String>,
    /// Only runs that chose some of the cases, or only those that did not.
    pub filtered: Option<bool>,
}

impl Filter {
    pub fn keeps(&self, run: &Command) -> bool {
        let fits =
            |asked: &Option<String>, fits: &dyn Fn(&str) -> bool| asked.as_deref().is_none_or(fits);
        fits(&self.project, &|name| is_named(&run.project, name))
            && fits(&self.worktree, &|path| is_in(&run.worktree, path))
            && fits(&self.target, &|target| holds(run, target))
            && fits(&self.command, &|command| run.command == command)
            && fits(&self.result, &|result| run.result() == result)
            && fits(&self.starter, &|name| started_by(&run.started_by, name))
            && fits(&self.fastgate, &|version| run.fastgate == version)
            && (self.filtered).is_none_or(|filtered| filtered == run.filter.is_some())
    }
}

/// Whether the project with this ID is the one `asked` means: by its whole ID, or by its name
/// without the hash that most IDs end with.
pub fn is_named(project: &str, asked: &str) -> bool {
    let hash = project
        .strip_prefix(asked)
        .and_then(|rest| rest.strip_prefix('-'));
    project == asked
        || hash
            .is_some_and(|hash| hash.len() == HASH && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_in(worktree: &str, asked: &str) -> bool {
    let asked = asked.trim_end_matches(['/', '\\']);
    let before = worktree.strip_suffix(asked);
    before.is_some_and(|before| before.is_empty() || before.ends_with(['/', '\\']))
}

fn holds(run: &Command, target: &str) -> bool {
    run.targets.iter().any(|t| t.target == target) || run.reused.iter().any(|r| r.target == target)
}

/// `claude` is enough for `Claude Code`.
fn started_by(starter: &Starter, asked: &str) -> bool {
    let (kind, agent, _) = starter.parts();
    let is_asked = |name: &str| name.eq_ignore_ascii_case(asked);
    kind == asked
        || agent
            .is_some_and(|agent| is_asked(agent) || agent.split(' ').next().is_some_and(is_asked))
}
