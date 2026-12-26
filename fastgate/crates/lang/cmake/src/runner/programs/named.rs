//! The paths a test names in its command after the program, in the values of its variables and in
//! `REQUIRED_FILES`, each with what is there by content, or that nothing is. Where a path is not
//! sure, the test keeps no pass.

use super::facts::cmake_own;
use super::places::Places;
use fastgate_reuse::program::{self, Hash};
use std::io::ErrorKind;
use std::path::Path;

/// The words that may name a path: each argument and what follows its first `=`, such as the path
/// in `--input=data.bin`, each part of a variable's value between `:` and `;`, and each required
/// file.
pub(super) fn candidates<'w>(
    arguments: &'w [String],
    env: &'w [String],
    required: &'w [String],
) -> Vec<&'w str> {
    let mut words = Vec::new();
    for word in arguments {
        words.push(word.as_str());
        words.extend(word.split_once('=').map(|(_, value)| value));
    }
    let values = env
        .iter()
        .filter_map(|word| word.split_once('=').map(|(_, value)| value));
    words.extend(values.flat_map(|value| value.split([':', ';'])));
    words.extend(required.iter().map(String::as_str));
    words.retain(|word| !word.is_empty());
    words
}

/// Each path among `words`, read from `folder`, with what is there. A word with no `/` that names
/// nothing in the folder is no path, such as a flag; a path that is not there counts as absent.
pub(super) fn named(
    places: &Places,
    folder: &Path,
    words: &[&str],
    hash: program::Hasher<'_>,
) -> Result<Vec<(String, Option<Hash>)>, String> {
    let mut named = Vec::new();
    for word in words {
        let path = folder.join(word);
        let digest = match std::fs::symlink_metadata(&path) {
            Ok(_) => Some(content(&path, hash)?),
            Err(why) if why.kind() == ErrorKind::NotFound => {
                if !word.contains('/') {
                    continue;
                }
                None
            }
            Err(why) => return Err(format!("{}: {why}", path.display())),
        };
        named.push((places.name(&path)?.name(), digest));
    }
    Ok(named)
}

/// What is at a path that is there: a file by its bytes, a folder by everything in it.
fn content(path: &Path, hash: program::Hasher<'_>) -> Result<Hash, String> {
    let shown = path.display();
    let meta = std::fs::metadata(path).map_err(|why| format!("{shown}: {why}"))?;
    if meta.is_dir() {
        return program::folder(path, &cmake_own, hash);
    }
    if !meta.is_file() {
        return Err(format!("it names {shown}, which is no file or folder"));
    }
    hash(path).ok_or_else(|| format!("{shown} cannot be read"))
}
