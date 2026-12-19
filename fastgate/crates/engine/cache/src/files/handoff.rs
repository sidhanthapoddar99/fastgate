//! Compact binary handoff of a checkout [`Files`] snapshot from coordinator to worker inside one
//! run, so workers reuse the coordinator's checkout look and compare against it after tests run.

use super::Files;
use super::git::{self, Head, Tree};
use super::scan::Table;
use super::stamp::Stamp;
use super::store::{In, Out};
use crate::declared::{Place, Scopes};
use fastgate_base::path::canonical;
use fastgate_workspace::config::project::ProjectFile;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const MAGIC: &[u8] = b"fastgate files handoff 1";
const WIDE_MAGIC: &[u8] = b"fastgate files wide 1";

impl Files {
    /// Encodes this checkout look into compact binary bytes for coordinator-to-worker handoff,
    /// returning `None` as soon as the output would exceed `max_bytes`.
    pub fn export_handoff_bounded(&self, max_bytes: usize) -> Option<Vec<u8>> {
        self.export_handoff_with_budget(max_bytes, |_| {})
    }

    fn export_handoff_with_budget(
        &self,
        max_bytes: usize,
        mut on_row: impl FnMut(&str),
    ) -> Option<Vec<u8>> {
        let cap = self
            .table
            .paths
            .len()
            .saturating_mul(96)
            .min(max_bytes)
            .min(1 << 20);
        let mut out = Out(Vec::with_capacity(cap));
        out.bytes(MAGIC);
        out.bytes(self.root.as_os_str().as_encoded_bytes());
        out.0.extend(self.index);
        match &self.scopes {
            Some(scopes) => {
                out.0.push(1);
                write_strings(&mut out, &scopes.target_names());
            }
            None => out.0.push(0),
        }
        out.number(self.heads.len() as u64);
        for head in &self.heads {
            for slot in head.0 {
                write_opt_stamp(&mut out, slot);
            }
        }
        if out.0.len() > max_bytes {
            return None;
        }
        write_string_iter(
            &mut out,
            self.nested.len(),
            self.nested.iter().map(String::as_str),
        );
        out.number(self.trees.len() as u64);
        for tree in &self.trees {
            out.bytes(tree.prefix.as_bytes());
            write_strings(&mut out, &tree.folders);
            write_string_iter(
                &mut out,
                tree.untracked.len(),
                tree.untracked.iter().map(String::as_str),
            );
            if out.0.len() > max_bytes {
                return None;
            }
        }
        out.number(self.table.paths.len() as u64);
        if out.0.len() > max_bytes {
            return None;
        }
        for (path, seen) in self.table.rows() {
            on_row(path);
            out.bytes(path.as_bytes());
            out.seen_exact(seen.as_ref());
            if out.0.len() > max_bytes {
                return None;
            }
        }
        out.number(self.table.refused.len() as u64);
        for (path, why) in self.table.refused.iter() {
            out.bytes(path.as_bytes());
            out.bytes(why.as_bytes());
            if out.0.len() > max_bytes {
                return None;
            }
        }
        out.0.push(u8::from(self.table.has_omitted));
        (out.0.len() <= max_bytes).then_some(out.0)
    }

    /// Reconstructs a checkout look encoded by [`Self::export_handoff`], returning `None` if the
    /// bytes are malformed, the checkout root differs, or any submodule cannot be reopened.
    pub fn import_handoff(bytes: &[u8], place: &Place<'_>, project: &ProjectFile) -> Option<Self> {
        let root = canonical(&place.repo.top).ok()?;
        let mut input = In(bytes);
        if input.bytes()? != MAGIC || input.bytes()? != root.as_os_str().as_encoded_bytes() {
            return None;
        }
        let index: [u8; 32] = input.take(32)?.try_into().ok()?;
        let scopes = read_scopes(&mut input, place, project)?;
        let heads = read_heads(&mut input)?;
        let nested: BTreeSet<String> = read_strings(&mut input)?.into_iter().collect();
        let trees = read_trees(&mut input, &root, place)?;
        let table = read_table(&mut input)?;
        if !input.0.is_empty() {
            return None;
        }
        Some(Self {
            repo: place.repo.clone(),
            scopes,
            root,
            folder: place.folder.clone(),
            exclude: place.exclude.clone(),
            heads,
            index,
            trees,
            nested,
            table,
            links: OnceLock::new(),
            whole: OnceLock::new(),
            widened: Mutex::default(),
            kept: None,
            hashed: 0,
            unwritten: 0,
        })
    }

    /// Encodes only the rows widened under `key` (a target name for whole-reach or `""` for a full
    /// checkout look) beyond this base look, stopping as soon as output would exceed `max_bytes`.
    pub fn export_widened_bounded(&self, key: &str, max_bytes: usize) -> Option<Vec<u8>> {
        self.export_widened_with_budget(key, max_bytes, |_| {})
    }

    fn export_widened_with_budget(
        &self,
        key: &str,
        max_bytes: usize,
        mut on_row: impl FnMut(usize),
    ) -> Option<Vec<u8>> {
        let wide = self.widened(key)?;
        if wide.table.paths.len() != self.table.paths.len() {
            return None;
        }
        let mut out = Out(Vec::with_capacity(256.min(max_bytes)));
        out.bytes(WIDE_MAGIC);
        out.0.push(u8::from(wide.table.has_omitted));
        let count_pos = out.0.len();
        out.number(0);
        if out.0.len() > max_bytes {
            return None;
        }
        let mut count = 0u64;
        for (idx, (base, now)) in self
            .table
            .seen
            .iter()
            .zip(wide.table.seen.iter())
            .enumerate()
        {
            if base.is_none()
                && let Some(seen) = now
            {
                on_row(idx);
                out.number(idx as u64);
                out.seen_exact(Some(seen));
                if out.0.len() > max_bytes {
                    return None;
                }
                count += 1;
            }
        }
        out.0[count_pos..count_pos + 8].copy_from_slice(&count.to_le_bytes());
        Some(out.0)
    }

    /// Restores a widened look under `key` (a target name for whole-reach, or `""` for an unscoped
    /// full checkout look) onto `self` and registers it in `self.widened`.
    pub fn import_widened(
        &self,
        key: &str,
        bytes: &[u8],
        place: &Place<'_>,
        project: &ProjectFile,
    ) -> Option<Arc<Files>> {
        let mut input = In(bytes);
        if input.bytes()? != WIDE_MAGIC {
            return None;
        }
        let has_omitted = match input.take(1)?[0] {
            0 => false,
            1 => true,
            _ => return None,
        };
        let count = usize::try_from(input.number()?).ok()?;
        let mut seen = (*self.table.seen).clone();
        for _ in 0..count {
            let idx = usize::try_from(input.number()?).ok()?;
            let entry = input.seen_exact()??;
            *seen.get_mut(idx)? = Some(entry);
        }
        if !input.0.is_empty() {
            return None;
        }
        let scopes = if key.is_empty() {
            None
        } else {
            Some(Arc::new(Scopes::of(place, project, ([key], true)).ok()?))
        };
        let wide = Arc::new(Files {
            repo: self.repo.clone(),
            scopes,
            root: self.root.clone(),
            folder: self.folder.clone(),
            exclude: self.exclude.clone(),
            heads: self.heads.clone(),
            index: self.index,
            trees: self.trees.clone(),
            nested: self.nested.clone(),
            table: Table {
                paths: Arc::clone(&self.table.paths),
                seen: Arc::new(seen),
                refused: Arc::clone(&self.table.refused),
                has_omitted,
            },
            links: OnceLock::new(),
            whole: OnceLock::new(),
            widened: Mutex::default(),
            kept: None,
            hashed: 0,
            unwritten: 0,
        });
        self.keep_widened(key, &wide);
        Some(wide)
    }

    /// Index of `path` in this look's sorted path list, for compact `Opens::within` handoff.
    pub(crate) fn path_index(&self, path: &Path) -> Option<u32> {
        let text = fastgate_base::path::slashes(path)?;
        let pos = self.table.position(&text)?;
        u32::try_from(pos).ok()
    }

    /// Path at `idx` in this look's sorted path list.
    pub(crate) fn path_at(&self, idx: u32) -> Option<PathBuf> {
        self.table.paths.get(idx as usize).map(PathBuf::from)
    }
}

fn write_strings(out: &mut Out, items: &[String]) {
    write_string_iter(out, items.len(), items.iter().map(String::as_str));
}

fn write_string_iter<'a>(out: &mut Out, len: usize, items: impl Iterator<Item = &'a str>) {
    out.number(len as u64);
    for item in items {
        out.bytes(item.as_bytes());
    }
}

fn read_string(input: &mut In<'_>) -> Option<String> {
    String::from_utf8(input.bytes()?.to_vec()).ok()
}

fn read_strings(input: &mut In<'_>) -> Option<Vec<String>> {
    let count = usize::try_from(input.number()?).ok()?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(read_string(input)?);
    }
    Some(out)
}

fn read_scopes(
    input: &mut In<'_>,
    place: &Place<'_>,
    project: &ProjectFile,
) -> Option<Option<Arc<Scopes>>> {
    match input.take(1)?[0] {
        0 => Some(None),
        1 => {
            let names = read_strings(input)?;
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            Some(Some(Arc::new(
                Scopes::of(place, project, (refs, false)).ok()?,
            )))
        }
        _ => None,
    }
}

fn read_heads(input: &mut In<'_>) -> Option<Vec<Head>> {
    let count = usize::try_from(input.number()?).ok()?;
    let mut heads = Vec::with_capacity(count);
    for _ in 0..count {
        heads.push(Head([read_opt_stamp(input)?, read_opt_stamp(input)?]));
    }
    Some(heads)
}

fn read_trees(input: &mut In<'_>, root: &Path, place: &Place<'_>) -> Option<Vec<Tree>> {
    let count = usize::try_from(input.number()?).ok()?;
    if count == 0 {
        return None;
    }
    let mut trees = Vec::with_capacity(count);
    for idx in 0..count {
        let prefix = read_string(input)?;
        let folders = read_strings(input)?;
        let untracked: BTreeSet<String> = read_strings(input)?.into_iter().collect();
        let repo = if idx == 0 {
            if !prefix.is_empty() {
                return None;
            }
            place.repo.clone()
        } else {
            git::submodule(root, prefix.trim_end_matches('/')).ok()??
        };
        trees.push(Tree {
            prefix,
            repo,
            folders,
            untracked: Arc::new(untracked),
        });
    }
    Some(trees)
}

fn read_table(input: &mut In<'_>) -> Option<Table> {
    let row_count = usize::try_from(input.number()?).ok()?;
    let mut paths = Vec::with_capacity(row_count);
    let mut seen = Vec::with_capacity(row_count);
    for _ in 0..row_count {
        paths.push(read_string(input)?);
        seen.push(input.seen_exact()?);
    }
    let refused_count = usize::try_from(input.number()?).ok()?;
    let mut refused = BTreeMap::new();
    for _ in 0..refused_count {
        refused.insert(read_string(input)?, read_string(input)?);
    }
    let has_omitted = match input.take(1)?[0] {
        0 => false,
        1 => true,
        _ => return None,
    };
    Some(Table {
        paths: Arc::new(paths),
        seen: Arc::new(seen),
        refused: Arc::new(refused),
        has_omitted,
    })
}

fn write_opt_stamp(out: &mut Out, stamp: Option<Stamp>) {
    match stamp {
        None => out.0.push(0),
        Some(stamp) => {
            out.0.push(1);
            for number in stamp.numbers() {
                out.number(number);
            }
        }
    }
}

fn read_opt_stamp(input: &mut In<'_>) -> Option<Option<Stamp>> {
    match input.take(1)?[0] {
        0 => Some(None),
        1 => Some(Some(input.stamp()?)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::load::{Find, LoadOptions, load};
    use fastgate_workspace::git::Repo;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn u3_binary_encoders_stop_at_first_excess_row() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        for i in 0..30 {
            std::fs::write(root.join(format!("a/f{i:02}.txt")), format!("a-{i}\n")).unwrap();
            std::fs::write(root.join(format!("b/g{i:02}.txt")), format!("b-{i}\n")).unwrap();
        }
        fastgate_workspace::config::migrate::write_test_project(
            root.join("fastgate.toml"),
            "[boundary.ba]\npaths = ['a/**']\n\
             [boundary.bb]\npaths = ['b/**']\n\
             [target.ta]\nboundary = 'ba'\nrunner = 'command'\ncommand = ['true']\n\
             [target.tb]\nboundary = 'bb'\nrunner = 'command'\ncommand = ['true']\n",
        )
        .unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .env("GIT_AUTHOR_NAME", "test")
                    .env("GIT_AUTHOR_EMAIL", "test@example.com")
                    .env("GIT_COMMITTER_NAME", "test")
                    .env("GIT_COMMITTER_EMAIL", "test@example.com")
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);

        let loaded = load(&LoadOptions::files_only(Find::File(
            root.join("fastgate.toml"),
        )))
        .unwrap();
        let repo = Repo::open(&loaded.root).unwrap();
        let place = Arc::new(Place {
            repo,
            folder: dir.path().join("idx"),
            exclude: Default::default(),
            hints: Default::default(),
            compiled: &loaded.compiled,
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let listing =
            crate::declared::Listing::look_scoped(place, deadline, &loaded.project, ["ta"])
                .unwrap();
        let base = listing.files();
        let total_rows = base.table.paths.len();
        assert!(total_rows >= 60);

        let full = base.export_handoff_bounded(1 << 20).expect("full fits");
        let mut visited_base = 0usize;
        assert!(
            base.export_handoff_with_budget(full.len() / 3, |_| visited_base += 1)
                .is_none()
        );
        assert!(
            visited_base < total_rows,
            "base binary encoder must stop before traversing all {total_rows} rows (visited={visited_base})"
        );

        let _ = listing.checkout(deadline).unwrap().expect("widened");
        let full_wide = base
            .export_widened_bounded("", 1 << 20)
            .expect("full widened fits");
        let mut visited_wide = 0usize;
        assert!(
            base.export_widened_with_budget("", full_wide.len() / 3, |_| visited_wide += 1)
                .is_none()
        );
        assert!(
            visited_wide < 30,
            "widened binary encoder must stop before traversing all widened rows (visited={visited_wide})"
        );
    }
}
