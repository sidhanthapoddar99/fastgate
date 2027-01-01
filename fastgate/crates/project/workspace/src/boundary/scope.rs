//! Which files count for a target: those that its boundaries own, without what counts nowhere.
//! `.fastignore` says that for every boundary alike.

use super::ignored::{default_ignored_as, ignored_tree};
use super::{Tracking, beside, dependencies};
use crate::config::form::files::is_config;
use crate::config::project::ProjectFile;
use crate::config::{FastIgnore, IGNORED, IgnoreDecision};
use crate::select::chosen::Chosen;
use crate::select::matcher::project_glob;
use crate::select::{Compiled, Pattern};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

/// Whether the file at `path`, which Git treats as `tracking`, counts for no boundary: a line of
/// `.fastignore` leaves it out, or no line speaks of it and the built-in list does. A line with `!`
/// takes a file back that the built-in list leaves out.
pub fn counts_nowhere(fastignore: &FastIgnore, path: &str, tracking: Tracking) -> bool {
    match fastignore.decide(path.as_ref(), false) {
        IgnoreDecision::Skipped => true,
        IgnoreDecision::Kept => false,
        IgnoreDecision::Unmatched => {
            path == IGNORED || is_config(path) || default_ignored_as(path, tracking)
        }
    }
}

/// The paths of one boundary.
#[derive(Clone, Debug)]
struct Lane {
    /// The lines as the config has them.
    lines: Vec<String>,
    globs: Chosen,
}

/// Every list this process compiled, by its lines. Each target that uses a boundary asks for the
/// boundary's list again, and compiling is most of that work. The lines are the whole input, so a
/// config that changed is another list.
static COMPILED: Mutex<Option<HashMap<Vec<String>, Arc<Lane>>>> = Mutex::new(None);

impl Lane {
    /// These lines compiled, once for the whole process.
    fn compile<'a>(lines: impl Iterator<Item = &'a String>) -> Result<Arc<Self>, String> {
        let lines: Vec<String> = lines.cloned().collect();
        let kept = || COMPILED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = kept().as_ref().and_then(|all| all.get(&lines)) {
            return Ok(found.clone());
        }
        let made = Arc::new(Self::new(&lines)?);
        // Another thread may have compiled the same list meanwhile. The first one stays.
        let mut all = kept();
        let place = all.get_or_insert_default().entry(lines);
        Ok(place.or_insert(made).clone())
    }

    fn new(lines: &[String]) -> Result<Self, String> {
        let globs = lines.iter().cloned();
        let globs: Vec<_> = globs
            .map(|glob| Pattern::in_file(glob, Path::new("")))
            .collect();
        let mut faults = Vec::new();
        let globs = Chosen::new(&globs, "the `paths` of a boundary", &mut faults);
        let globs = globs.ok_or_else(|| {
            let first = faults.into_iter().next();
            first.map_or_else(String::new, |fault| fault.cause)
        })?;
        let lines = lines.to_vec();
        Ok(Self { lines, globs })
    }
}

/// A target's transitive project paths, before its explicit reads and build facts are added.
#[derive(Clone, Debug)]
pub struct Scope {
    lanes: Vec<Arc<Lane>>,
    fastignore: FastIgnore,
    /// Whether every file that the boundaries own counts, also one that counts nowhere else.
    whole: bool,
}

/// Two scopes hash alike when they have the same paths as written, the same `.fastignore` files and
/// the same reach, so they decide every path alike.
impl std::hash::Hash for Scope {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        for lane in &self.lanes {
            lane.lines.hash(state);
        }
        self.fastignore.digest().hash(state);
        self.whole.hash(state);
    }
}

impl Scope {
    /// Compile the paths of the target's boundary and of those that it uses.
    pub fn new(project: &ProjectFile, target: &str) -> Result<Self, String> {
        let boundaries = dependencies(project, target)?.into_iter();
        let lanes = boundaries.map(|one| Lane::compile(one.paths.iter().map(|p| &p.value)));
        Ok(Self {
            lanes: lanes.collect::<Result<_, _>>()?,
            fastignore: project.fastignore.clone(),
            whole: false,
        })
    }

    /// The same boundaries, with every file that they own, whatever `.fastignore` and the built-in
    /// list leave out: the reach of a target that may read any file there.
    pub fn reaching_all(project: &ProjectFile, target: &str) -> Result<Self, String> {
        let scope = Self::new(project, target)?;
        Ok(Self {
            whole: true,
            ..scope
        })
    }

    /// [`Self::new`], and each boundary [`beside`] it as its own units count it: what they have
    /// `made` is no file of it.
    pub fn counted(
        (project, compiled): (&ProjectFile, &Compiled),
        target: &str,
        made: &[Pattern],
    ) -> Result<Self, String> {
        let mut scope = Self::new(project, target)?;
        // An output outside the project lies in no boundary.
        let made = made
            .iter()
            .map(|p| &p.glob)
            .filter(|p| project_glob(p).is_ok());
        let made: Vec<_> = made
            .flat_map(|p| [format!("!{p}"), format!("!{p}/**")])
            .collect();
        for boundary in beside(project, compiled, target).into_values() {
            let paths = boundary.paths.iter().map(|p| &p.value).chain(&made);
            scope.lanes.push(Lane::compile(paths)?);
        }
        Ok(scope)
    }

    /// Whether any boundary in scope owns and counts this file, which Git treats as `tracking`.
    pub fn matches(&self, path: &str, tracking: Tracking) -> bool {
        self.owns(path) && (self.whole || !counts_nowhere(&self.fastignore, path, tracking))
    }

    /// Whether a boundary in scope owns `path`, or could own a path below it, whatever counts
    /// nowhere: the target's reach, its own lane and the lanes it uses.
    pub fn reaches(&self, path: &str) -> bool {
        self.owns(path) || self.leads_below(path)
    }

    /// Whether a path of a boundary in scope that begins with a name could match below `path`.
    pub fn names_below(&self, path: &str) -> bool {
        let folder = path.trim_end_matches('/');
        self.lanes.iter().any(|lane| lane.globs.names_below(folder))
    }

    /// Whether a boundary in scope owns this file and it counts although Git or the built-in list
    /// leaves it out, because `.fastignore` takes it back or every file counts.
    pub fn takes_back(&self, path: &str) -> bool {
        self.owns(path) && (self.whole || self.fastignore.keeps(path.as_ref(), false))
    }

    /// Whether [`Self::takes_back`] could hold for a path below this folder.
    pub fn may_take_back_below(&self, path: &str) -> bool {
        (is_root(path) || self.leads_below(path))
            && (self.whole || self.fastignore.may_keep_below(path.as_ref()))
    }

    /// Whether a walk must enter a directory. A line that matches just the directory's name may
    /// leave its children visible, so only prune full subtrees.
    pub fn may_contain(&self, path: &str) -> bool {
        is_root(path)
            || self.leads_below(path) && (!ignored_tree(path) || self.may_take_back_below(path))
    }

    /// Whether a boundary in scope owns the file `path`, whatever its filters leave out.
    pub fn owns(&self, path: &str) -> bool {
        self.lanes.iter().any(|lane| lane.globs.names(path))
    }

    fn leads_below(&self, path: &str) -> bool {
        let folder = path.trim_end_matches('/');
        let mut lanes = self.lanes.iter();
        lanes.any(|lane| lane.globs.can_hold_below(folder))
    }
}

/// Whether `path` is the project's main folder.
fn is_root(path: &str) -> bool {
    matches!(path, "" | ".")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane(lines: &[&str]) -> Arc<Lane> {
        let lines: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
        Lane::compile(lines.iter()).expect("globs")
    }

    #[test]
    fn a_list_is_compiled_once_and_another_order_or_line_is_another_list() {
        let first = lane(&["src/**", "!src/gen/**"]);
        assert!(Arc::ptr_eq(&first, &lane(&["src/**", "!src/gen/**"])));
        assert!(!first.globs.names("src/gen/a.rs"));
        assert!(lane(&["src/**"]).globs.names("src/gen/a.rs"));
        assert!(lane(&["!src/gen/**", "src/**"]).globs.names("src/gen/a.rs"));
    }

    #[test]
    fn threads_that_compile_one_list_at_once_share_it() {
        let together = std::sync::Barrier::new(8);
        let made: Vec<Arc<Lane>> = std::thread::scope(|all| {
            let compile = || {
                together.wait();
                lane(&["at-once/**", "!at-once/gen/**"])
            };
            let threads: Vec<_> = (0..8).map(|_| all.spawn(compile)).collect();
            let made = threads.into_iter().map(|one| one.join().expect("a list"));
            made.collect()
        });
        assert!(made.iter().all(|one| Arc::ptr_eq(one, &made[0])));
    }

    #[test]
    fn a_list_that_does_not_compile_says_so_every_time() {
        let bad = ["src/[".to_owned()];
        for _ in 0..2 {
            let why = Lane::compile(bad.iter()).expect_err("an open class");
            assert!(why.contains("src/["), "{why}");
        }
    }
}
