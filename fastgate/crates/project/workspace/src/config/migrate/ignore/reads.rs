//! Merge each target's two inherited lists before changing the boundary defaults.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use toml_edit::{Array, DocumentMut, Item, TableLike};

const OLD: &str = "include-ignored";

#[derive(Clone, Default)]
struct Lists {
    reads: Option<Array>,
    extra: Option<Array>,
}

impl Lists {
    /// Apply only the lists a table sets. An empty list is an explicit override.
    fn update(&self, root: &Path, table: &mut dyn TableLike) -> Result<Self, String> {
        let reads = list(table.get("reads"), "reads")?;
        let extra = list(table.remove(OLD).as_ref(), OLD)?;
        if (reads.is_some() || extra.is_some())
            && let Some(add) = extra.as_ref().or(self.extra.as_ref())
        {
            extend(root, table, self.reads.as_ref(), add)?;
        }
        Ok(Self {
            reads: reads.or_else(|| self.reads.clone()),
            extra: extra.or_else(|| self.extra.clone()),
        })
    }
}

/// Local targets and overrides still inherit the original, separate lists.
#[derive(Default)]
pub(super) struct Inherited {
    boundaries: BTreeMap<String, Lists>,
    targets: BTreeMap<String, Lists>,
    /// Which target values would mask a later change to the other inherited list.
    masked: BTreeSet<(String, &'static str)>,
}

impl Inherited {
    pub(super) fn apply(
        &mut self,
        root: &Path,
        doc: &mut DocumentMut,
        boundary: Option<&str>,
    ) -> Result<(), String> {
        let empty = Lists::default();
        if let Some(name) = boundary {
            let defaults = empty.update(root, doc.as_table_mut())?;
            self.boundaries.insert(name.into(), defaults);
        } else if let Some(overrides) = doc.get_mut("boundary").and_then(Item::as_table_like_mut) {
            for (name, item) in overrides.iter_mut() {
                let values = item
                    .as_table_like_mut()
                    .ok_or("expected a boundary table")?;
                self.override_boundary(root, name.get(), values)?;
            }
        }
        let Some(targets) = doc.get_mut("target").and_then(Item::as_table_like_mut) else {
            return Ok(());
        };
        for (name, item) in targets.iter_mut() {
            let target = item.as_table_like_mut().ok_or("expected a target table")?;
            let owner = boundary.or_else(|| target.get("boundary").and_then(Item::as_str));
            if let Some(owner) = owner {
                let reads = target.contains_key("reads");
                let extra = target.contains_key(OLD);
                if reads != extra {
                    self.masked
                        .insert((owner.to_owned(), if reads { OLD } else { "reads" }));
                }
            }
            let base = owner
                .and_then(|owner| self.boundaries.get(owner))
                .or_else(|| self.targets.get(name.get()))
                .unwrap_or(&empty);
            let effective = base.update(root, target)?;
            self.targets.insert(name.get().to_owned(), effective);
        }
        Ok(())
    }

    fn override_boundary(
        &mut self,
        root: &Path,
        name: &str,
        values: &mut dyn TableLike,
    ) -> Result<(), String> {
        for key in ["reads", OLD] {
            if values.contains_key(key) && self.masked.contains(&(name.to_owned(), key)) {
                return Err(format!(
                    "a local `boundary.{name}.{key}` would be hidden by a target's merged reads. \
                     Move that override to the affected targets before migrating"
                ));
            }
        }
        let defaults = self.boundaries.entry(name.to_owned()).or_default();
        *defaults = defaults.update(root, values)?;
        Ok(())
    }
}

fn list(item: Option<&Item>, key: &str) -> Result<Option<Array>, String> {
    item.map(|item| {
        item.as_array()
            .cloned()
            .ok_or_else(|| format!("`{key}` must be a list"))
    })
    .transpose()
}

fn extend(
    root: &Path,
    table: &mut dyn TableLike,
    inherited: Option<&Array>,
    extra: &Array,
) -> Result<(), String> {
    if !table.contains_key("reads") {
        let mut reads = Array::new();
        for item in inherited.into_iter().flatten() {
            reads.push(item.as_str().ok_or("expected a path in reads")?);
        }
        table.insert("reads", toml_edit::value(reads));
    }
    let reads = table
        .get_mut("reads")
        .and_then(Item::as_array_mut)
        .ok_or("reads must be a list")?;
    for value in extra {
        let original = value.as_str().ok_or("expected a path in include-ignored")?;
        let path = original.trim_end_matches('/');
        crate::select::matcher::project_glob(path)?;
        let folder = original.ends_with('/')
            || (!path.contains(['*', '?', '[', '{', '\\']) && root.join(path).is_dir());
        let glob = if folder {
            format!("{path}/**")
        } else {
            path.to_owned()
        };
        if !reads.iter().any(|item| item.as_str() == Some(&glob)) {
            reads.push(glob);
        }
    }
    Ok(())
}
