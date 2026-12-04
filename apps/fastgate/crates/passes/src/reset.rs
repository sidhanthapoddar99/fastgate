//! An explicitly enabled target derives new recipe keys without changing evidence for old keys.

use crate::Store;
use crate::disk::layout::TARGET_RESETS;
use crate::disk::{file, ids};
use crate::error::{At, damaged, not_stored};
use fastgate_tree::{Digest, Recipe};
use std::io::Read;

const TOKEN_BYTES: usize = 16;

impl Store {
    /// Replaces this target's reset token. Other targets and existing passes keep their keys.
    pub fn reset_target(&self, target: &str) -> fastgate_diag::Result<()> {
        let name = target_key(target)?;
        let tree = &self.tree;
        let path = tree.join(TARGET_RESETS);
        tree.make(TARGET_RESETS).at(&path, "made")?;
        let folder = tree.child(TARGET_RESETS).at(&path, "opened")?;
        let token = ids::random_id().at(&path, "given a reset token")?;
        file::replace(&folder, &name, &token).at(&folder.join(&name), "replaced")?;
        tree.sync().at(tree.path(), "flushed")
    }

    /// Derives a target recipe's W, using the last explicit reset if present. Reads only.
    pub fn weak_for_target(&self, target: &str, recipe: &Recipe) -> fastgate_diag::Result<Digest> {
        let name = target_key(target)?;
        let tree = &self.tree;
        let Some(folder) = tree
            .child_if_present(TARGET_RESETS)
            .at(&tree.join(TARGET_RESETS), "opened")?
        else {
            return Ok(recipe.weak());
        };
        let path = folder.join(&name);
        let Some(file) = folder.open_file(&name).at(&path, "opened")? else {
            return Ok(recipe.weak());
        };
        let mut bytes = Vec::with_capacity(TOKEN_BYTES + 1);
        file.take((TOKEN_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .at(&path, "read")?;
        let token = bytes
            .try_into()
            .map_err(|_| damaged(&path, "the target reset token has the wrong length"))?;
        Ok(recipe.weak_with_reset(&token))
    }
}

fn target_key(target: &str) -> fastgate_diag::Result<String> {
    if target.is_empty() {
        return Err(not_stored("a target needs a name"));
    }
    Ok(Digest::of(target.as_bytes()).to_string())
}
