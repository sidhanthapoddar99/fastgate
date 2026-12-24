//! A template's inputs: the files its globs match, hashed by content.
//!
//! A glob is walked from its literal start folder only, such as `apps/database/postgres/migrations`
//! for `apps/database/postgres/migrations/*.sql`, so a large project tree is never walked whole. A
//! glob that matches no file is an error, because a typo would otherwise leave a migration out of the
//! template's name, and a changed migration would then reuse a stale template.

use fastgate_diag::{Diagnostic, codes::db as code};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

mod stamps;
mod watch;
#[cfg(feature = "test-fixtures")]
pub(crate) use watch::UNWATCHED;
pub(crate) use watch::Watch;

/// Each matched file, relative to the project root with `/` separators, and its content hash, in
/// path order.
pub(crate) fn hash_inputs(
    root: &Path,
    globs: &[String],
) -> fastgate_diag::Result<Vec<(String, String)>> {
    hash_files(input_files(root, globs)?)
}

fn input_files(root: &Path, globs: &[String]) -> fastgate_diag::Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    for pattern in globs {
        let matcher = fastgate_base::glob::path(pattern)
            .map_err(|e| usage(format!("the template input `{pattern}` is not a glob: {e}")))?
            .compile_matcher();
        let start = literal_start(pattern);
        let mut found = 0;
        for path in walk(&root.join(&start))? {
            let rel = relative(root, &path)?;
            if matcher.is_match(&rel) {
                if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
                    return Err(usage(format!(
                        "the template input `{pattern}` matches the link {rel}; name the file it points to instead"
                    )));
                }
                out.push((rel, path));
                found += 1;
            }
        }
        if found == 0 {
            return Err(usage(format!(
                "the template input `{pattern}` matches no file under {}",
                root.display()
            )));
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// Each word of a command that names a regular file under `root`, such as `scripts/migrate.ts`,
/// with that file's content hash, so two worktrees that run the same words with different scripts
/// get different templates. Other words, such as `bun` or a flag, are left out.
pub(crate) fn hash_named_files(
    root: &Path,
    words: &[String],
) -> fastgate_diag::Result<Vec<(String, String)>> {
    hash_files(named_files(root, words)?)
}

fn named_files(root: &Path, words: &[String]) -> fastgate_diag::Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    for word in words {
        let path = root.join(word);
        if word.is_empty() || !path.starts_with(root) {
            continue;
        }
        if let Ok(metadata) = std::fs::symlink_metadata(&path) {
            if metadata.is_symlink() {
                return Err(usage(format!(
                    "the database command names the link `{word}`; name the file it points to instead"
                )));
            }
            if metadata.is_file() {
                out.push((word.clone(), path));
            }
        }
    }
    Ok(out)
}

fn hash_files(files: Vec<(String, PathBuf)>) -> fastgate_diag::Result<Vec<(String, String)>> {
    files
        .into_iter()
        .map(|(name, path)| {
            let bytes = std::fs::read(&path).map_err(|e| io(&path, &e))?;
            Ok((name, fastgate_base::hex::encode(Sha256::digest(&bytes))))
        })
        .collect()
}

/// The folder before the first component with a glob character.
fn literal_start(pattern: &str) -> PathBuf {
    pattern
        .split('/')
        .take_while(|c| !c.contains(['*', '?', '[', '{']))
        .collect::<Vec<_>>()
        .join("/")
        .into()
}

/// Every file under `start`, or `start` itself when it is a file. Links are not followed: each
/// comes back as it is, and a glob that matches one is an error, because its target could change
/// without the key changing.
fn walk(start: &Path) -> fastgate_diag::Result<Vec<PathBuf>> {
    let meta = match std::fs::symlink_metadata(start) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io(start, &e)),
    };
    if !meta.is_dir() {
        return Ok(if meta.is_file() || meta.file_type().is_symlink() {
            vec![start.to_owned()]
        } else {
            Vec::new()
        });
    }
    let mut files = Vec::new();
    for entry in std::fs::read_dir(start).map_err(|e| io(start, &e))? {
        let entry = entry.map_err(|e| io(start, &e))?;
        files.extend(walk(&entry.path())?);
    }
    Ok(files)
}

fn relative(root: &Path, path: &Path) -> fastgate_diag::Result<String> {
    let rel = path
        .strip_prefix(root)
        .map_err(|_| usage(format!("{} is outside the project", path.display())))?;
    rel.to_str()
        .map(|s| s.replace('\\', "/"))
        .ok_or_else(|| usage(format!("{} is not a UTF-8 path", rel.display())))
}

fn usage(cause: String) -> Box<Diagnostic> {
    Diagnostic::error(&fastgate_diag::codes::config::BAD_VALUE, cause)
        .next("fastgate config show")
        .boxed()
}

fn io(path: &Path, e: &std::io::Error) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::TEMPLATE_FAILED,
        format!("cannot read the template input {}: {e}", path.display()),
    )
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_database_named_hook_links_are_not_omitted() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("actual"), "hook").unwrap();
        std::os::unix::fs::symlink("actual", root.path().join("hook.sh")).unwrap();
        let error = hash_named_files(root.path(), &["sh".into(), "hook.sh".into()]).unwrap_err();
        assert!(error.cause.contains("hook.sh"), "{}", error.cause);
    }

    #[test]
    fn globs_match_inside_their_folder_and_a_missing_match_is_an_error() {
        let dir = tempfile::tempdir().expect("dir");
        let m = dir.path().join("db/migrations");
        std::fs::create_dir_all(m.join("nested")).expect("mkdir");
        std::fs::write(m.join("1_a.sql"), "a").expect("write");
        std::fs::write(m.join("2_b.sql"), "b").expect("write");
        std::fs::write(m.join("nested/3_c.sql"), "c").expect("write");
        std::fs::write(dir.path().join("run.ts"), "r").expect("write");
        let got = hash_inputs(dir.path(), &["db/migrations/*.sql".into(), "run.ts".into()])
            .expect("inputs");
        let names: Vec<_> = got.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            names,
            ["db/migrations/1_a.sql", "db/migrations/2_b.sql", "run.ts"]
        );
        let deep = hash_inputs(dir.path(), &["db/**/*.sql".into()]).expect("inputs");
        assert_eq!(deep.len(), 3);
        assert!(hash_inputs(dir.path(), &["db/migrations/*.SQL".into()]).is_err());
        std::fs::write(m.join("2_b.sql"), "changed").expect("write");
        let after = hash_inputs(dir.path(), &["db/migrations/*.sql".into(), "run.ts".into()])
            .expect("inputs");
        assert_ne!(got, after);
    }

    #[test]
    fn a_matched_link_is_an_error_and_named_scripts_are_hashed() {
        let dir = tempfile::tempdir().expect("dir");
        let m = dir.path().join("db");
        std::fs::create_dir_all(&m).expect("mkdir");
        std::fs::write(m.join("1.sql"), "a").expect("write");
        std::os::unix::fs::symlink(dir.path().join("elsewhere.sql"), m.join("2.sql"))
            .expect("link");
        let e = hash_inputs(dir.path(), &["db/*.sql".into()]).expect_err("a link");
        assert!(e.cause.contains("link"), "{}", e.cause);
        std::fs::write(dir.path().join("migrate.ts"), "one").expect("write");
        let words = [
            "bun".to_owned(),
            "migrate.ts".to_owned(),
            "--flag".to_owned(),
        ];
        let a = hash_named_files(dir.path(), &words).expect("hashed");
        assert_eq!(a.len(), 1);
        std::fs::write(dir.path().join("migrate.ts"), "two").expect("write");
        assert_ne!(a, hash_named_files(dir.path(), &words).expect("hashed"));
    }
}
