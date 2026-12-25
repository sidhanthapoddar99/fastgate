//! What an edit leads to by the config alone, asked for many paths of one run.

use super::{Changes, Compiled, deciding_rules, rung, select};
use crate::boundary::Tracking;
use fastgate_diag::Diagnostic;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

/// The targets and the check units that an edit starts.
type Names = Rc<BTreeSet<String>>;

/// The names that an edit of each path leads to. A project has thousands of files and a few dozen
/// kinds of them, so it selects once for each [`Kind`] and answers each path once.
pub struct Routes<'c> {
    compiled: &'c Compiled,
    kinds: RefCell<HashMap<Kind, Names>>,
    paths: RefCell<HashMap<String, Names>>,
}

/// All that a selection takes from a path: two paths with the same of it lead to the same names.
#[derive(PartialEq, Eq, Hash)]
struct Kind {
    rules: Vec<usize>,
    readers: Vec<String>,
    databases: Vec<String>,
}

impl Kind {
    fn of(compiled: &Compiled, path: &str) -> Self {
        let readers = compiled.readers(path).map(|(name, _)| name.to_owned());
        let databases = compiled.database_readers(path);
        Self {
            rules: deciding_rules(compiled, path, Tracking::of(false)),
            readers: readers.collect(),
            databases: databases.map(|(name, ..)| name.to_owned()).collect(),
        }
    }
}

impl<'c> Routes<'c> {
    pub fn new(compiled: &'c Compiled) -> Self {
        Self {
            compiled,
            kinds: RefCell::default(),
            paths: RefCell::default(),
        }
    }

    /// Whether an edit of the tracked file at `path` leads to one of `names`.
    pub fn lead(&self, path: &str, names: &BTreeSet<&str>) -> Result<bool, Vec<Diagnostic>> {
        let led = self.from(path)?;
        Ok(names.iter().any(|name| led.contains(*name)))
    }

    fn from(&self, path: &str) -> Result<Names, Vec<Diagnostic>> {
        if let Some(known) = self.paths.borrow().get(path) {
            return Ok(known.clone());
        }
        let kind = Kind::of(self.compiled, path);
        let known = self.kinds.borrow().get(&kind).cloned();
        let names = match known {
            Some(names) => names,
            None => Rc::new(self.selected(path)?),
        };
        self.kinds.borrow_mut().insert(kind, names.clone());
        let mut paths = self.paths.borrow_mut();
        paths.insert(path.to_owned(), names.clone());
        Ok(names)
    }

    fn selected(&self, path: &str) -> Result<BTreeSet<String>, Vec<Diagnostic>> {
        let changes = Changes {
            paths: vec![path.to_owned()],
            ..Changes::default()
        };
        let plan = select(self.compiled, &changes)?;
        Ok(rung::led(self.compiled, plan))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Find, LoadOptions, load};

    const CONFIG: &str = r#"
[boundary.api]
paths = ["api/**"]
[boundary.web]
paths = ["web/**"]
uses = ["api"]
[target.api-tests]
boundary = "api"
runner = "command"
command = ["true"]
[target.web-tests]
boundary = "web"
runner = "command"
command = ["true"]
reads = ["data/*.json"]
"#;

    #[test]
    fn many_paths_of_one_kind_are_one_selection_with_the_answer_of_each_path_alone() {
        let folder = tempfile::tempdir().expect("a folder");
        let main = folder.path().join("fastgate.toml");
        crate::config::migrate::write_test_project(&main, CONFIG).expect("written");
        let options = LoadOptions::files_only(Find::File(main));
        let loaded = load(&options).expect("a valid config");
        let routes = Routes::new(&loaded.compiled);
        let led = |path: &str| {
            let of =
                ["api-tests", "web-tests"].map(|name| routes.lead(path, &BTreeSet::from([name])));
            of.map(|led| led.expect("an answer"))
        };
        for at in 0..50 {
            assert_eq!(led(&format!("api/{at}.py")), [true, true]);
            assert_eq!(led(&format!("web/{at}.ts")), [false, true]);
            assert_eq!(led(&format!("data/{at}.json")), [false, true]);
            assert_eq!(led(&format!("data/{at}.csv")), [false, false]);
        }
        assert_eq!(routes.kinds.borrow().len(), 4);
    }
}
