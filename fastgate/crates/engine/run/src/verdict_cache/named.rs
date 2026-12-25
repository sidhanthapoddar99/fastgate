//! Which files and folders of the project the words of a command name. A folder counts with every
//! file in it that Git does not ignore, so whoever asks takes those from its look at the checkout.

use fastgate_base::path::project_path;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The paths that `word` can name for a command that starts in `folder`, from the project's main
/// folder, whether or not something is there: the word itself, and the path in `--name=<path>`, in
/// `<path>:<rest>` and in a list with commas of these. The project's main folder is never one.
pub(crate) fn paths(root: &Path, folder: &Path, word: &str) -> BTreeSet<PathBuf> {
    let paths = pieces(word).filter_map(|piece| project_path(root, folder.join(piece).to_str()?));
    let paths = paths.map(PathBuf::from);
    paths
        .filter(|path| !fastgate_base::forbidden(path))
        .collect()
}

/// Whether `word` hands the whole project to a command that starts in `folder`.
pub(crate) fn whole_project(root: &Path, folder: &Path, word: &str) -> bool {
    pieces(word).any(|piece| {
        let below = folder.join(piece).join("x");
        below.to_str().and_then(|below| project_path(root, below)) == Some("x".to_owned())
    })
}

fn pieces(word: &str) -> impl Iterator<Item = &str> {
    let plain = !word.contains(['\0', '\n']) && !word.contains("://");
    let word = plain.then_some(word);
    let listed = word.into_iter().flat_map(|word| word.split(','));
    let all = word.into_iter().chain(listed).flat_map(|part| {
        let value = part.split_once('=').map(|(_, value)| value);
        [Some(part), value].into_iter().flatten()
    });
    let all = all.flat_map(|text| {
        let path = text.split_once(':').map(|(path, _)| path);
        [Some(text), path].into_iter().flatten()
    });
    all.filter(|piece| !piece.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_names_the_path_in_each_form_that_programs_know() {
        let root = Path::new("/p");
        for (folder, word, named) in [
            ("/p", "app", &["app"][..]),
            ("/p", "/p/app/", &["app"]),
            (
                "/p",
                "--file=app/Dockerfile",
                &["--file=app/Dockerfile", "app/Dockerfile"],
            ),
            ("/p", "/p/mig:/data:ro", &["mig", "mig:/data:ro"]),
            ("/p/db", "../mig:/data", &["mig", "mig:/data"]),
            ("/p/db", ".", &["db"]),
            ("/p", "/elsewhere/app", &[]),
            ("/p", "http://host/app", &[]),
            ("/p", "app/.env", &[]),
        ] {
            let found = paths(root, Path::new(folder), word);
            let named: BTreeSet<_> = named.iter().map(PathBuf::from).collect();
            assert_eq!(found, named, "{word} in {folder}");
        }
        let mount = paths(root, root, "type=bind,source=/p/mig,target=/data");
        assert!(mount.contains(Path::new("mig")), "{mount:?}");
    }

    #[test]
    fn the_whole_project_is_told_apart_from_a_folder_of_it() {
        let root = Path::new("/p");
        for (folder, word, whole) in [
            ("/p", ".", true),
            ("/p", "/p", true),
            ("/p", "/p:/work", true),
            ("/p", "--project-directory=.", true),
            ("/p/db", "..", true),
            ("/p/db", ".", false),
            ("/p", "app", false),
            ("/p", "/", false),
            ("/p", "", false),
        ] {
            let found = whole_project(root, Path::new(folder), word);
            assert_eq!(found, whole, "{word} in {folder}");
        }
    }
}
