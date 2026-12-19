//! Match full module paths across the target's native binaries, before a user filter narrows them.

use super::RunIgnored;

pub(super) struct Modules<'a> {
    paths: &'a [String],
    found: Vec<bool>,
}

impl<'a> Modules<'a> {
    pub(super) fn new(paths: &'a [String]) -> Self {
        Self {
            paths,
            found: vec![false; paths.len()],
        }
    }

    pub(super) fn select(&mut self, name: &str, ignored: bool, mode: RunIgnored) -> bool {
        if self.paths.is_empty() {
            return true;
        }
        // Paths are sorted and cannot overlap. Only the last path before the name can match.
        let end = self.paths.partition_point(|path| path.as_str() <= name);
        if end == 0 || !name.starts_with(&self.paths[end - 1]) {
            return false;
        }
        self.found[end - 1] |= match mode {
            RunIgnored::Only => ignored,
            RunIgnored::Default => !ignored,
            RunIgnored::All => true,
        };
        true
    }

    pub(super) fn missing(&self) -> Option<&str> {
        self.found
            .iter()
            .position(|hit| !hit)
            .map(|i| self.paths[i].as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_modules_must_each_match_an_eligible_case() {
        let paths = ["api::".to_owned(), "db::read::".to_owned()];
        let mut modules = Modules::new(&paths);
        for other in [
            "api_extra::one",
            "nested::api::one",
            "db::write::one",
            "setup",
        ] {
            assert!(!modules.select(other, true, RunIgnored::Only));
        }
        modules.select("api::one", false, RunIgnored::Only);
        assert!(modules.select("db::read::nested::one", true, RunIgnored::Only));
        assert_eq!(modules.missing(), Some("api::"));
        assert!(modules.select("api::two", true, RunIgnored::Only));
        assert_eq!(modules.missing(), None);
    }

    #[test]
    fn skipped_ignored_cases_only_satisfy_an_inclusive_mode() {
        let paths = ["api::".to_owned()];
        for mode in [RunIgnored::Default, RunIgnored::All] {
            let mut modules = Modules::new(&paths);
            assert!(modules.select("api::one", true, mode));
            assert_eq!(modules.missing().is_some(), mode == RunIgnored::Default);
            assert!(modules.select("api::two", false, mode));
            assert_eq!(modules.missing(), None);
        }
    }
}
