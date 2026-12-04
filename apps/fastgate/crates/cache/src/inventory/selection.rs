use fastgate_diag::Diagnostic;
use fastgate_workspace::select::{Changes, Compiled, Plan};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError},
};

/// Retain only the pure selection results of the most recent candidate lists in a run.
#[derive(Clone, Default)]
pub struct SelectionMemo(Arc<Mutex<VecDeque<Entry>>>);

const MAX_PLANS: usize = 2;

struct Entry {
    compiled: Compiled,
    changes: Changes,
    plan: Arc<Plan>,
}

impl SelectionMemo {
    pub(super) fn select(
        &self,
        compiled: &Compiled,
        changes: Changes,
    ) -> Result<Arc<Plan>, Vec<Diagnostic>> {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = entries
            .iter()
            .position(|entry| entry.compiled.same_instance(compiled) && entry.changes == changes)
        {
            let entry = entries
                .remove(index)
                .expect("the matched entry is in the memo");
            let plan = Arc::clone(&entry.plan);
            entries.push_front(entry);
            return Ok(plan);
        }
        let plan = Arc::new(fastgate_workspace::select::select(compiled, &changes)?);
        entries.push_front(Entry {
            compiled: compiled.clone(),
            changes,
            plan: Arc::clone(&plan),
        });
        entries.truncate(MAX_PLANS);
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load};

    #[test]
    fn an_equal_query_reuses_a_plan_equal_to_fresh_selection() {
        let model = compiled("original");
        let changes = changes(&["src/a.rs", "src/b.rs"]);
        let memo = SelectionMemo::default();
        let first = memo.select(&model, changes.clone()).unwrap();
        let second = memo.select(&model.clone(), changes.clone()).unwrap();
        assert_eq!(
            *second,
            fastgate_workspace::select::select(&model, &changes).unwrap()
        );
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn a_changed_or_reordered_path_list_misses() {
        let model = compiled("original");
        let memo = SelectionMemo::default();
        let original = memo
            .select(&model, changes(&["src/a.rs", "src/b.rs"]))
            .unwrap();
        for paths in [["src/a.rs", "src/c.rs"], ["src/b.rs", "src/a.rs"]] {
            let changed = changes(&paths);
            let next = memo.select(&model, changed.clone()).unwrap();
            assert!(!Arc::ptr_eq(&original, &next));
            assert_eq!(
                *next,
                fastgate_workspace::select::select(&model, &changed).unwrap()
            );
        }
    }

    #[test]
    fn a_different_compilation_misses_even_for_equal_rules() {
        let model = compiled("original");
        let changes = changes(&["src/a.rs"]);
        let memo = SelectionMemo::default();
        let original = memo.select(&model, changes.clone()).unwrap();
        let recompiled = Compiled::new(model.model().clone()).unwrap();
        for model in [recompiled, compiled("other")] {
            let next = memo.select(&model, changes.clone()).unwrap();
            assert!(!Arc::ptr_eq(&original, &next));
            assert_eq!(
                *next,
                fastgate_workspace::select::select(&model, &changes).unwrap()
            );
        }
    }

    fn changes(paths: &[&str]) -> Changes {
        Changes {
            paths: paths.iter().map(|path| (*path).into()).collect(),
            outside: Vec::new(),
        }
    }

    fn compiled(name: &str) -> Compiled {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("fastgate.toml"),
            format!(
                "[target.{name}]\nrunner = \"command\"\ncommand = [\"true\"]\nowns = [\"src/**\"]\n"
            ),
        )
        .unwrap();
        load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
            .unwrap()
            .compiled
    }
}
