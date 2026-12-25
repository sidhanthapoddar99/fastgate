//! Load only the rule files Git names. Its index supplies all tracked names, even below a
//! Git-ignored folder. A hidden, untracked file can never narrow an input set.
use super::{ConfigFile, FASTIGNORE, Found, LOCAL_FOLDER, PROJECT_FOLDER};
use crate::{
    config::{FastIgnore, form::files},
    git::Repo,
};
use fastgate_base::config_files::OLD_MAIN;
use fastgate_base::fs::inspect::{self, Identity};
use fastgate_diag::{Diagnostic, codes};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub(super) struct LoadedRules {
    pub fastignore: FastIgnore,
    pub rule_index: Option<(Repo, Option<Identity>)>,
    pub missing_rule: Option<String>,
}

pub(super) fn load(root: &Path, found: &mut Found) -> fastgate_diag::Result<LoadedRules> {
    let mut files = BTreeMap::new();
    if let Some(Some(text)) = found.contents.get(&root.join(FASTIGNORE)) {
        files.insert(FASTIGNORE.to_owned(), text.clone());
    }
    let mut missing_rule = None;
    let mut rule_index = None;
    if crate::git::in_a_checkout(root)
        && let Ok(repo) = Repo::open_kept(root)
    {
        let index = repo.index_identity();
        let mut paths = BTreeSet::from([
            OLD_MAIN.to_owned(),
            FASTIGNORE.to_owned(),
            ".fastgate/boundaries/".into(),
        ]);
        // A check that starts one of them stops in a checkout where Git left it out.
        let scripts = files::scripts(root);
        let consulted = found.files.keys().filter_map(|p| p.strip_prefix(root).ok());
        for path in consulted.chain(scripts.iter().map(PathBuf::as_path)) {
            let own = path.starts_with(PROJECT_FOLDER) && !path.starts_with(LOCAL_FOLDER);
            if own && let Some(name) = fastgate_base::path::slashes(path) {
                paths.insert(name);
            }
        }
        let listed = repo.rules(&paths)?;
        missing_rule = listed.removed;
        for name in listed.files {
            if !read(root, &name, found, &mut files)? {
                missing_rule = Some(name)
            }
        }
        warn(root, listed.hidden, found, &mut files);
        if repo.index_identity() != index {
            return Err(error(
                "Git's index changed while reading .fastignore files. Run again.".into(),
            ));
        }
        rule_index = Some((repo, index));
    }
    let fastignore = FastIgnore::checked(files).map_err(|(at, message)| {
        Diagnostic::error(&codes::config::IGNORE_LINE, message)
            .at(at)
            .boxed()
    })?;
    Ok(LoadedRules {
        fastignore,
        rule_index,
        missing_rule,
    })
}

fn read(
    root: &Path,
    name: &str,
    found: &mut Found,
    files: &mut BTreeMap<String, String>,
) -> fastgate_diag::Result<bool> {
    let path = Path::new(name);
    if !path.ends_with(FASTIGNORE) || !fastgate_base::path::checkout_label(name) {
        return Err(error("expected a project-relative .fastignore file".into()));
    }
    if files.contains_key(name) {
        return Ok(true);
    }
    // The working tree is the truth: a tracked file deleted from disk is gone, even before the
    // deletion is staged, as `fastgate config migrate` leaves the old `.fastgate/.fastignore`.
    let exists =
        inspect::regular(root, path).map_err(|e| error(format!("cannot load `{name}`: {e}")))?;
    let at = root.join(path);
    if !exists {
        found.files.insert(at.clone(), ConfigFile::Optional);
        found.absent(&at);
        return Ok(false);
    }
    if path.iter().any(|part| part == ".fastgate") {
        return Err(error(format!(
            "`{name}` is under .fastgate/. Move the file outside that folder. Use `fastgate config migrate` for the old project layout."
        )));
    }
    let path = at;
    found.files.insert(path.clone(), ConfigFile::Required);
    if let Some(text) = found.read_file(&path) {
        files.insert(name.to_owned(), text);
    }
    Ok(true)
}

fn warn(root: &Path, paths: Vec<String>, found: &mut Found, files: &mut BTreeMap<String, String>) {
    for path in paths {
        files.remove(&path);
        if root.join(&path).exists() {
            found.warnings.push(Diagnostic::warning(&codes::config::HIDDEN_CONFIG,
                format!("Git ignores `{path}`. Remove the ignore rule or use `git add -f -- {path}` and commit the file. An ignored untracked .fastignore cannot exclude inputs.")));
        }
    }
}

fn error(message: String) -> Box<Diagnostic> {
    Diagnostic::error(&codes::config::IGNORE_LINE, message).boxed()
}
