//! Ignore policies belong to the boundary that declares them. A target using another
//! boundary inherits that boundary's inputs exactly as the other boundary sees them.

use super::ignored::{builtin_ignored, ignored_tree};
use super::{Tracking, beside, dependencies};
use crate::config::de::Sourced;
use crate::config::form::files::is_config;
use crate::config::keys::boundaries::Docs;
use crate::config::project::{BoundaryDef, ProjectFile};
use crate::select::matcher::project_glob;
use crate::select::{Compiled, Pattern};
use globset::{GlobSet, GlobSetBuilder};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

/// The characters that make a glob's name match more than itself.
const WILD: [char; 5] = ['*', '?', '[', '{', '\\'];

/// A list of globs. An entry that starts with `!` takes back what the entries before it matched,
/// and a later plain entry may match it again: the last entry that matches a path decides.
#[derive(Debug, Clone)]
struct Patterns {
    set: GlobSet,
    /// With any `!` entry: every entry in order without its `!`, and whether it had one.
    ordered: Option<(GlobSet, Vec<bool>)>,
    /// Each plain glob up to its first wildcard.
    prefixes: Vec<String>,
    globs: Vec<String>,
    /// Every entry as the config wrote it, in order.
    source: Vec<String>,
}

/// Every list this process compiled, by its entries. Each target that uses a boundary asks for the
/// boundary's lists again, and compiling is most of that work. The entries are the whole input, so
/// a config that changed is another list.
static COMPILED: Mutex<Option<HashMap<Vec<String>, Arc<Patterns>>>> = Mutex::new(None);

impl Patterns {
    /// These entries compiled, once for the whole process.
    fn compile<'a>(globs: impl Iterator<Item = &'a String>) -> Result<Arc<Self>, String> {
        let globs: Vec<String> = globs.cloned().collect();
        let kept = || COMPILED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = kept().as_ref().and_then(|all| all.get(&globs)) {
            return Ok(found.clone());
        }
        let made = Arc::new(Self::new(&globs)?);
        // Another thread may have compiled the same list meanwhile. The first one stays.
        let mut all = kept();
        let place = all.get_or_insert_default().entry(globs);
        Ok(place.or_insert(made).clone())
    }

    fn new(globs: &[String]) -> Result<Self, String> {
        let (mut builder, mut all) = (GlobSetBuilder::new(), GlobSetBuilder::new());
        let (mut prefixes, mut kept, mut back) = (Vec::new(), Vec::new(), Vec::new());
        for glob in globs {
            let taken = glob.strip_prefix('!');
            let compiled = project_glob(taken.unwrap_or(glob))?;
            all.add(compiled.clone());
            back.push(taken.is_some());
            if taken.is_some() {
                continue;
            }
            builder.add(compiled);
            let end = glob.find(WILD).unwrap_or(glob.len());
            prefixes.push(glob[..end].to_owned());
            kept.push(glob.clone());
        }
        let set = builder.build().map_err(|why| why.to_string())?;
        let ordered = match back.contains(&true) {
            true => Some((all.build().map_err(|why| why.to_string())?, back)),
            false => None,
        };
        Ok(Self {
            set,
            ordered,
            prefixes,
            globs: kept,
            source: globs.to_vec(),
        })
    }

    /// Whether the last entry that matches the path is a plain one.
    fn matches(&self, path: &str) -> bool {
        self.set.is_match(path)
            && self.ordered.as_ref().is_none_or(|(all, back)| {
                let last = all.matches(path).into_iter().max();
                last.is_some_and(|at| !back[at])
            })
    }

    /// Whether a glob could match a path below the folder whose names are `folder`.
    fn holds_below(&self, folder: &[&str]) -> bool {
        self.globs
            .iter()
            .any(|glob| matches!(reach(glob, folder), Reach::Any | Reach::Deeper))
    }

    /// Whether an entry after every plain one takes back all that `folder`, which ends in `/`, can
    /// hold. Only a `/**` at its end covers every depth: `gen/*` leaves `gen/deep/x`.
    fn taken_back(&self, folder: &str) -> bool {
        self.ordered.as_ref().is_some_and(|(all, back)| {
            let last = back.iter().rposition(|back| !back);
            let whole = |at: usize| Some(at) > last && self.source[at].ends_with("/**");
            all.matches(folder).into_iter().any(whole)
        })
    }

    /// Whether a plain glob could match a descendant of `folder`, which ends in `/` and has the
    /// names `names`: its literal prefix allows it, and none of its literal names differs from the
    /// folder's name at the same depth. A glob that ends above the folder keeps the prefix answer,
    /// because a folder it matches may select what lies below.
    fn below(&self, folder: &str, names: &[&str]) -> bool {
        self.leads_below(folder, names, |_| true)
    }

    /// The same, asked only of the globs that begin with a name. One such as `**/x` could match below
    /// every folder, so it says nothing about this one.
    fn names_below(&self, folder: &str, names: &[&str]) -> bool {
        self.leads_below(folder, names, |prefix| !prefix.is_empty())
    }

    fn leads_below(&self, folder: &str, names: &[&str], asked: impl Fn(&str) -> bool) -> bool {
        if self.taken_back(folder) {
            return false;
        }
        self.prefixes.iter().zip(&self.globs).any(|(prefix, glob)| {
            asked(prefix)
                && (prefix.starts_with(folder) || folder.starts_with(prefix.as_str()))
                && reach(glob, names) != Reach::Never
        })
    }
}

/// How far a glob could match along a folder's names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// A literal name differs from the folder's, so nothing at or below the folder matches.
    Never,
    /// The glob ends above the folder.
    Above,
    /// The glob ends at the folder itself.
    At,
    /// The glob has names left for what lies below.
    Deeper,
    /// The glob may match at any depth from here.
    Any,
}

/// How far `glob` could match along `folder`, read name by name. Only `*` and `?` are read: they
/// never match a `/`, so each stays in one name and meets any one name, and a `**` name meets any
/// depth. A class, a brace or a backslash may hold a `/` in its text, so splitting the glob on `/`
/// would misread it, and an empty name is never a folder's: a glob with any of them may match
/// anywhere.
fn reach(glob: &str, folder: &[&str]) -> Reach {
    if glob.contains(['[', ']', '{', '}', '\\']) || glob.split('/').any(str::is_empty) {
        return Reach::Any;
    }
    let mut parts = glob.split('/');
    for name in folder {
        match parts.next() {
            None => return Reach::Above,
            Some("**") => return Reach::Any,
            Some(part) if part.contains(['*', '?']) || part == *name => {}
            Some(_) => return Reach::Never,
        }
    }
    match parts.next() {
        None => Reach::At,
        Some(_) => Reach::Deeper,
    }
}

/// Project and boundary filters combined. Explicit includes win over all ignores.
#[derive(Clone, Debug)]
pub struct Filter {
    pub(crate) fastignore: crate::config::FastIgnore,
    ignore: Arc<Patterns>,
    /// The folders that `ignore` leaves out whole.
    subtrees: Arc<Patterns>,
    include: Arc<Patterns>,
    /// Whether the built-in doc rule leaves documentation out.
    docs: Docs,
}

impl Filter {
    /// Combine project settings with those of the named boundary.
    pub fn new(project: &ProjectFile, name: &str) -> Result<Self, String> {
        let entry = project
            .boundary
            .get(name)
            .ok_or_else(|| format!("no boundary `{name}`"))?;
        Self::of(project, &entry.value)
    }

    fn of(project: &ProjectFile, boundary: &BoundaryDef) -> Result<Self, String> {
        Self::including(project, boundary, None)
    }

    /// The boundary's filter with `more` added to its includes, as a committed `include` would.
    fn including(
        project: &ProjectFile,
        boundary: &BoundaryDef,
        more: Option<&str>,
    ) -> Result<Self, String> {
        let (ignore, mut include) = Self::globs(project, boundary);
        include.extend(more.map(str::to_owned));
        let mut filter = Self::from_globs(&ignore, &include, Self::docs(project, boundary))?;
        filter.fastignore = project.fastignore.clone();
        Ok(filter)
    }

    /// The boundary's own `docs`, else `[boundaries] docs`, else `exclude`.
    pub(crate) fn docs(project: &ProjectFile, boundary: &BoundaryDef) -> Docs {
        project.boundaries.docs(boundary.docs.as_ref())
    }

    /// The rule model carries these combined lists so it need not retain the project.
    pub(crate) fn globs(
        project: &ProjectFile,
        boundary: &BoundaryDef,
    ) -> (Vec<String>, Vec<String>) {
        let both = |global: &[Sourced<String>], local: &[Sourced<String>]| {
            global
                .iter()
                .chain(local)
                .map(|g| g.value.clone())
                .collect()
        };
        (
            both(&[], &boundary.ignore),
            both(&project.include, &boundary.include),
        )
    }

    /// Compile combined project and boundary patterns already stored on a selection rule.
    pub fn from_globs(ignore: &[String], include: &[String], docs: Docs) -> Result<Self, String> {
        // A `!` entry can take back a path below an ignored folder, so no folder is skipped whole.
        let whole = !ignore.iter().any(|glob| glob.starts_with('!'));
        let folder = |glob: &String| match glob == "**" {
            true => Some(glob.clone()),
            false => glob.strip_suffix("/**").map(str::to_owned),
        };
        let subtrees: Vec<String> = ignore.iter().filter(|_| whole).filter_map(folder).collect();
        Ok(Self {
            fastignore: Default::default(),
            subtrees: Patterns::compile(subtrees.iter())?,
            ignore: Patterns::compile(ignore.iter())?,
            include: Patterns::compile(include.iter())?,
            docs,
        })
    }

    fn skips_tree(&self, path: &str) -> bool {
        ignored_tree(path)
            || (!self.subtrees.globs.is_empty()
                && std::path::Path::new(path)
                    .ancestors()
                    .any(|p| self.subtrees.set.is_match(p)))
    }

    /// Whether an include explicitly overrides ignores. This does not check ownership.
    pub fn includes(&self, path: &str) -> bool {
        self.include.matches(path)
            || (!self.ignore.matches(path) && self.fastignore.keeps(path.as_ref(), false))
    }

    /// Whether to skip a path after applying the combined include and ignore patterns. The
    /// built-in list applies as `tracking` and the boundary's `docs` say; the config's own lists
    /// apply to every file.
    pub fn ignored(&self, path: &str, tracking: Tracking) -> bool {
        (is_config(path)
            || builtin_ignored(path, tracking, self.docs)
            || self.ignore.matches(path)
            || self.fastignore.skips(path.as_ref(), false))
            && !self.includes(path)
    }
}

/// A target's transitive project paths, before its explicit reads and build facts are added.
#[derive(Clone, Debug)]
pub struct Scope(Vec<(Arc<Patterns>, Filter)>);

/// Two scopes hash alike when every boundary in them has the same globs as written, the same
/// documentation rule and the same `.fastignore` files, so they decide every path alike.
impl std::hash::Hash for Scope {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        for (paths, filter) in &self.0 {
            paths.source.hash(state);
            filter.ignore.source.hash(state);
            filter.include.source.hash(state);
            filter.docs.hash(state);
            filter.fastignore.digest().hash(state);
        }
    }
}

impl Scope {
    /// Compile ownership and filters for the target and the boundaries it uses.
    pub fn new(project: &ProjectFile, target: &str) -> Result<Self, String> {
        Self::including(project, target, None)
    }

    /// The same boundaries, each with an `include` of every path, so every file they own counts
    /// whatever their ignore lists say: the reach of a target that may read any file there.
    pub fn reaching_all(project: &ProjectFile, target: &str) -> Result<Self, String> {
        Self::including(project, target, Some("**"))
    }

    /// [`Self::new`], and each boundary [`beside`] it as its own units count it: what they have
    /// `made` is no file of it, so no `include` brings it back.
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
            scope
                .0
                .push((Patterns::compile(paths)?, Filter::of(project, boundary)?));
        }
        Ok(scope)
    }

    fn including(project: &ProjectFile, target: &str, more: Option<&str>) -> Result<Self, String> {
        let mut groups = Vec::new();
        for boundary in dependencies(project, target)? {
            let paths = Patterns::compile(boundary.paths.iter().map(|p| &p.value))?;
            groups.push((paths, Filter::including(project, boundary, more)?));
        }
        Ok(Self(groups))
    }

    /// Whether any boundary in scope owns and counts this file, which Git treats as `tracking`.
    pub fn matches(&self, path: &str, tracking: Tracking) -> bool {
        self.0
            .iter()
            .any(|(paths, filter)| paths.matches(path) && !filter.ignored(path, tracking))
    }

    /// Whether a boundary in scope owns the file `path`, whatever its filters leave out.
    pub fn owns(&self, path: &str) -> bool {
        self.0.iter().any(|(paths, _)| paths.matches(path))
    }

    /// Whether a boundary in scope owns `path`, or could own a path below it, whatever its
    /// filters leave out: the target's reach, its own lane and the lanes it uses.
    pub fn reaches(&self, path: &str) -> bool {
        let folder: Vec<&str> = path.trim_end_matches('/').split('/').collect();
        self.0
            .iter()
            .any(|(paths, _)| paths.matches(path) || paths.holds_below(&folder))
    }

    /// Whether a path of a boundary in scope that begins with a name could match below `path`.
    pub fn names_below(&self, path: &str) -> bool {
        let folder = format!("{}/", path.trim_end_matches('/'));
        let names = names(&folder);
        let mut scope = self.0.iter();
        scope.any(|(paths, _)| paths.names_below(&folder, &names))
    }

    /// Whether a boundary in scope owns and force-includes this file.
    pub fn explicitly_includes(&self, path: &str) -> bool {
        self.0
            .iter()
            .any(|(paths, filter)| paths.matches(path) && filter.includes(path))
    }

    /// Whether a forced include could reach a descendant of this directory.
    pub fn may_include(&self, path: &str) -> bool {
        self.included_below(path, true)
    }

    /// A boundary include can override even a project-wide exclusion.
    pub fn forces_below(&self, path: &str) -> bool {
        self.included_below(path, false)
    }

    fn included_below(&self, path: &str, project_rules: bool) -> bool {
        let folder = if path.is_empty() || path == "." {
            String::new()
        } else {
            format!("{}/", path.trim_end_matches('/'))
        };
        let names = names(&folder);
        self.0.iter().any(|(paths, filter)| {
            paths.below(&folder, &names)
                && (filter.include.below(&folder, &names)
                    || project_rules && filter.fastignore.may_keep_below(path.as_ref()))
        })
    }

    /// Whether a walk must enter a directory. A glob that matches just the directory name may
    /// leave its children visible, so only prune full subtrees.
    pub fn may_contain(&self, path: &str) -> bool {
        if path.is_empty() || path == "." {
            return true;
        }
        let folder = format!("{}/", path.trim_end_matches('/'));
        let names = names(&folder);
        self.0.iter().any(|(paths, filter)| {
            paths.below(&folder, &names)
                && (!filter.skips_tree(path)
                    || (filter.include.below(&folder, &names)
                        || filter.fastignore.may_keep_below(path.as_ref())))
        })
    }
}

/// The names of a folder spelled with a trailing `/`, or none for the root.
fn names(folder: &str) -> Vec<&str> {
    folder.split('/').filter(|name| !name.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(globs: &[&str]) -> Arc<Patterns> {
        let globs: Vec<String> = globs.iter().map(|glob| (*glob).to_owned()).collect();
        Patterns::compile(globs.iter()).expect("globs")
    }

    #[test]
    fn a_list_is_compiled_once_and_another_order_or_entry_is_another_list() {
        let first = list(&["src/**", "!src/gen/**"]);
        assert!(Arc::ptr_eq(&first, &list(&["src/**", "!src/gen/**"])));
        assert!(!first.matches("src/gen/a.rs"));
        assert!(list(&["src/**"]).matches("src/gen/a.rs"));
        assert!(list(&["!src/gen/**", "src/**"]).matches("src/gen/a.rs"));
    }

    #[test]
    fn threads_that_compile_one_list_at_once_share_it() {
        let together = std::sync::Barrier::new(8);
        let made: Vec<Arc<Patterns>> = std::thread::scope(|all| {
            let compile = || {
                together.wait();
                list(&["at-once/**", "!at-once/gen/**"])
            };
            let threads: Vec<_> = (0..8).map(|_| all.spawn(compile)).collect();
            let made = threads.into_iter().map(|one| one.join().expect("a list"));
            made.collect()
        });
        assert!(made.iter().all(|one| Arc::ptr_eq(one, &made[0])));
    }

    /// The includes of the project stand before those of a boundary, so a plain entry can follow.
    #[test]
    fn a_folder_taken_back_whole_is_open_again_for_a_later_entry() {
        let below = |globs: &[&str]| list(globs).below("src/gen/", &["src", "gen"]);
        for whole in ["!src/gen/**", "!src/**", "!**/g?n/**"] {
            assert!(!below(&["src/**", whole]), "{whole}");
            assert!(below(&["src/**", whole, "src/gen/keep.rs"]), "{whole}");
        }
        for part in [
            "!src/gen",
            "!src/gen/*",
            "!src/gen/*/**",
            "!src/*",
            "!src/gen/**/x.rs",
        ] {
            assert!(below(&["src/**", part]), "{part}");
        }
    }

    #[test]
    fn a_list_that_does_not_compile_says_so_every_time() {
        let bad = ["src/[".to_owned()];
        for _ in 0..2 {
            Patterns::compile(bad.iter()).expect_err("an open class");
        }
    }
}
