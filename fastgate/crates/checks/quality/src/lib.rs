//! Where code changes often, how it grows and which files change together.

mod files;
mod history;
mod pairs;
mod weeks;

#[cfg(test)]
mod tests;

use fastgate_diag::{Diagnostic, Result, codes};
use fastgate_workspace::git::Repo;
use serde::Serialize;

/// Milliseconds since the Unix epoch, including the start and excluding the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Period {
    pub since_ms: i64,
    pub until_ms: i64,
}

/// Current sizes and the changes in one period, in project-relative paths.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Code {
    pub commits: usize,
    /// The oldest available commit when a shallow checkout cuts into the period.
    pub history_since_ms: Option<i64>,
    pub code: Amount,
    pub tests: Amount,
    pub places: Vec<Place>,
    pub pairs: Vec<Pair>,
    pub unread: Vec<String>,
    pub parts: Vec<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Amount {
    pub files: usize,
    pub lines: u64,
    pub weeks: Vec<Week>,
}

/// A week counted back from the end of the period. Only the first can be short.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Week {
    pub start_ms: i64,
    pub added: u64,
    pub removed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Place {
    pub path: String,
    pub part: String,
    pub lines: u64,
    pub changes: usize,
    pub weeks: Vec<Week>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pair {
    pub paths: [String; 2],
    pub together: usize,
    /// Each file's changes in commits small enough to count for pairs.
    pub changes: [usize; 2],
}

/// Fractions of current code lines and of all changes to the listed code files.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Held {
    pub lines: f64,
    pub changes: f64,
}

impl Code {
    /// The closest package above a project-relative path, or the project root.
    pub fn part_of(&self, mut path: &str) -> &str {
        while let Some((parent, _)) = path.rsplit_once('/') {
            if let Ok(i) = self
                .parts
                .binary_search_by(|part| part.as_str().cmp(parent))
            {
                return &self.parts[i];
            }
            path = parent;
        }
        "."
    }

    pub fn held(&self, top: usize) -> Held {
        let first = self.places.iter().take(top);
        let lines: u64 = first.clone().map(|p| p.lines).sum();
        let changes: usize = first.map(|p| p.changes).sum();
        let all: usize = self.places.iter().map(|p| p.changes).sum();
        Held {
            lines: lines as f64 / self.code.lines.max(1) as f64,
            changes: changes as f64 / all.max(1) as f64,
        }
    }
}

/// Read one snapshot of the tracked files alongside one walk back from HEAD.
pub fn read(repo: &Repo, period: Period) -> Result<Code> {
    if period.since_ms >= period.until_ms {
        return Err(Diagnostic::error(&codes::cli::USAGE, "the period holds no time").boxed());
    }
    let Some(head) = repo.head()? else {
        return Ok(Code::default());
    };
    let (log, files) =
        fastgate_base::parallel::along(|| history::log(repo, &head, period), || files::read(repo));
    history::count(files?, &log?, &repo.prefix, period)
}

fn scope(repo: &Repo) -> String {
    format!(":(literal){}", repo.prefix.strip_suffix('/').unwrap_or("."))
}

fn invalid(command: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &codes::git::GIT_FAILED,
        format!("`{command}` returned an invalid record"),
    )
    .boxed()
}
