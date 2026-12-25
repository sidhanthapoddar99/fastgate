//! Which files the recipes make: those that a target waits for, which its key counts by the recipe, so
//! that nobody has to name them, and the others.

use super::Recipes;
use crate::config::load::path::is_glob;
use crate::select::Pattern;
use crate::select::chosen::{Chosen, taken};
use std::collections::BTreeSet;
use std::path::Path;

/// What some blocks write.
#[derive(Debug)]
pub struct Made<'a>(Vec<Writes<'a>>);

/// What one block writes.
#[derive(Debug)]
struct Writes<'a> {
    name: &'a str,
    set: Chosen,
    globs: &'a [Pattern],
}

impl Recipes {
    /// What the blocks behind `target` make, with those that these wait for.
    pub fn made(&self, target: &str) -> Made<'_> {
        self.by(self.needed([target]).into_iter())
    }

    /// What every block in the project makes.
    pub fn made_all(&self) -> Made<'_> {
        self.by(self.blocks.keys().map(String::as_str))
    }

    /// What all other blocks make, for which `target` does not wait.
    pub fn made_by_others(&self, target: &str) -> Made<'_> {
        let behind = self.needed([target]);
        let all = self.blocks.keys().map(String::as_str);
        self.by(all.filter(|name| !behind.contains(name)))
    }

    /// What those of `blocks` make for which `target` does not wait.
    pub fn made_beside(&self, target: &str, blocks: &BTreeSet<String>) -> Made<'_> {
        let behind = self.needed([target]);
        let all = self.blocks.keys().map(String::as_str);
        self.by(all.filter(|name| blocks.contains(*name) && !behind.contains(name)))
    }

    fn by<'a>(&'a self, blocks: impl Iterator<Item = &'a str>) -> Made<'a> {
        let writes = blocks.filter_map(|name| {
            let globs = &self.blocks[name].writes[..];
            let set = Chosen::new(globs, name, &mut Vec::new())?;
            Some(Writes { name, set, globs })
        });
        Made(writes.collect())
    }
}

impl Made<'_> {
    /// Whether one of the blocks makes the file at `path`, from the project's main folder.
    pub fn holds(&self, path: &str) -> bool {
        self.0.iter().any(|block| block.set.holds(path))
    }

    /// The block that makes the file at `path`.
    pub fn maker(&self, path: &str) -> Option<&str> {
        let block = self.0.iter().find(|block| block.set.holds(path))?;
        Some(block.name)
    }

    /// The block all of whose files, by one of its globs, lie in the folder `path`.
    pub fn filler(&self, path: &str) -> Option<&str> {
        let whole = |block: &&Writes| {
            let mut globs = taken(block.globs).filter(|at| is_glob(&at.glob));
            globs.any(|at| !path.is_empty() && folder(&at.glob) == Path::new(path))
        };
        Some(self.0.iter().find(whole)?.name)
    }

    /// Whether a block says that it makes `path`, by this name and not by a glob.
    pub fn names(&self, path: &str) -> bool {
        let mut globs = self.0.iter().flat_map(|block| taken(block.globs));
        globs.any(|at| at.glob == path)
    }

    /// Whether `read` may match a file that one of the blocks makes.
    pub fn may_match(&self, read: &Pattern) -> bool {
        self.0.iter().any(|block| block.may_match(read))
    }
}

impl Writes<'_> {
    /// Two globs show whether they share a file only once it is there, so it is enough that the
    /// folder of one lies in that of the other.
    fn may_match(&self, read: &Pattern) -> bool {
        let one = Chosen::new(std::slice::from_ref(read), "reads", &mut Vec::new());
        let named = |glob: &str| one.as_ref().is_some_and(|one| one.holds(glob));
        let may_meet = |glob: &str| {
            let (made, asked) = (folder(glob), folder(&read.glob));
            let nested = made.starts_with(&asked) || asked.starts_with(&made);
            nested && is_glob(glob) && is_glob(&read.glob)
        };
        let mut globs = taken(self.globs).map(|at| at.glob.as_str());
        self.set.holds(&read.glob) || globs.any(|glob| named(glob) || may_meet(glob))
    }
}

/// The folder that every file of `glob` lies in.
fn folder(glob: &str) -> std::path::PathBuf {
    let parts = Path::new(glob).iter();
    parts
        .take_while(|part| !part.to_str().is_none_or(is_glob))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glob_may_match_only_what_a_block_can_write() {
        let pattern = |glob: &str| Pattern::in_file(glob.into(), Path::new("x"));
        for (read, writes, may) in [
            ("made/a.txt", "made/a.txt", true),
            ("made/a.txt", "made/**", true),
            ("made/a.txt", "made", true),
            ("made", "made/a.txt", true),
            ("made/*.txt", "made/a.txt", true),
            ("made/a*", "made/*.txt", true),
            ("made/**/*.txt", "made/a/*", true),
            ("made/b.txt", "made/a.txt", false),
            ("made/*.json", "made/a.txt", false),
            ("other/*", "made/*", false),
            ("mad/*", "made/*", false),
        ] {
            let writes = [pattern(writes)];
            let set = Chosen::new(&writes, "writes", &mut Vec::new()).expect("a set");
            let globs = &writes[..];
            let name = "types";
            let made = Made(vec![Writes { name, set, globs }]);
            assert_eq!(made.may_match(&pattern(read)), may, "{read}, {writes:?}");
        }
    }

    #[test]
    fn a_path_leads_to_the_block_that_makes_it_or_fills_it() {
        let pattern = |glob: &str| Pattern::in_file(glob.into(), Path::new("x"));
        for (path, writes, makes, fills, names) in [
            ("web/made/a.txt", "web/made/**", true, false, false),
            ("web/made/a.txt", "web/made/a.txt", true, false, true),
            ("web/made", "web/made/**", false, true, false),
            ("web", "web/made/**", false, false, false),
            ("", "*.txt", false, false, false),
            ("web/other", "web/made/**", false, false, false),
        ] {
            let writes = [pattern(writes)];
            let set = Chosen::new(&writes, "writes", &mut Vec::new()).expect("a set");
            let (name, globs) = ("types", &writes[..]);
            let made = Made(vec![Writes { name, set, globs }]);
            let found = (made.maker(path), made.filler(path), made.names(path));
            let want = (makes.then_some(name), fills.then_some(name), names);
            assert_eq!(found, want, "{path}, {writes:?}");
        }
    }
}
