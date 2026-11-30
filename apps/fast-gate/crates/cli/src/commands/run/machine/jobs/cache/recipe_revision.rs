use super::{Unkeyable, source::digest_revision as revision};
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, ResolveFlags};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs::File, io::Read, path::PathBuf, time::Instant};

use fast_gate_config::{ConfigFile, IncludeGlobs};

type RecipePaths = BTreeMap<PathBuf, ConfigFile>;

pub(super) fn recheck(
    paths: &RecipePaths,
    includes: Option<&IncludeGlobs>,
    deadline: Instant,
    reload: impl FnOnce() -> bool,
) -> Result<[u8; 32], Unkeyable> {
    let current = || includes.is_none_or(|globs| globs.recheck(deadline));
    let before = snapshot(paths, deadline)?;
    if !current() || !reload() || snapshot(paths, deadline)? != before || !current() {
        return Err(Unkeyable(
            "the live command recipe or its include search changed before reuse".into(),
        ));
    }
    Ok(before)
}

pub(super) fn snapshot(paths: &RecipePaths, deadline: Instant) -> Result<[u8; 32], Unkeyable> {
    let mut result = Sha256::new();
    for (path, role) in paths {
        fast_gate_observe::probe::remaining(deadline).map_err(|_| unavailable())?;
        if fast_gate_observe::forbidden(path) {
            return Err(unavailable());
        }
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = open(path, flags);
        match fd {
            Ok(fd) => {
                result.update(b"present");
                present(path, File::from(fd), deadline, &mut result)?;
            }
            Err(rustix::io::Errno::NOENT) if *role == ConfigFile::Optional => {
                result.update(b"absent");
                absent(path, &mut result)?;
            }
            Err(_) => return Err(unavailable()),
        }
    }
    Ok(result.finalize().into())
}

fn open(path: &std::path::Path, flags: OFlags) -> rustix::io::Result<rustix::fd::OwnedFd> {
    fs::openat2(
        fs::CWD,
        path,
        flags,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
}

fn present(
    path: &std::path::Path,
    file: File,
    deadline: Instant,
    result: &mut Sha256,
) -> Result<(), Unkeyable> {
    let before = fs::fstat(&file).map_err(|_| unavailable())?;
    if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile || before.st_nlink != 1 {
        return Err(unavailable());
    }
    let length = u64::try_from(before.st_size).map_err(|_| unavailable())?;
    let expected = revision(&before);
    let digest = content(&file, length, deadline)?;
    let read = fs::fstat(&file).map_err(|_| unavailable())?;
    let named = fs::statat(fs::CWD, path, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| unavailable())?;
    if expected != revision(&read) || expected != revision(&named) {
        return Err(unavailable());
    }
    result.update(expected);
    result.update(digest);
    Ok(())
}

fn absent(path: &std::path::Path, result: &mut Sha256) -> Result<(), Unkeyable> {
    let parent = path.parent().ok_or_else(unavailable)?;
    let name = path.file_name().ok_or_else(unavailable)?;
    let dir = open(parent, OFlags::PATH | OFlags::CLOEXEC | OFlags::DIRECTORY)
        .map_err(|_| unavailable())?;
    let expected = revision(&fs::fstat(&dir).map_err(|_| unavailable())?);
    if !matches!(
        fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW),
        Err(rustix::io::Errno::NOENT)
    ) || revision(
        &fs::statat(fs::CWD, parent, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| unavailable())?,
    ) != expected
    {
        return Err(unavailable());
    }
    result.update(expected);
    Ok(())
}

fn content(file: &File, length: u64, deadline: Instant) -> Result<[u8; 32], Unkeyable> {
    let mut input = file.take(length + 1);
    let mut bytes = [0; 8192];
    let mut digest = Sha256::new();
    loop {
        fast_gate_observe::probe::remaining(deadline).map_err(|_| unavailable())?;
        let count = input.read(&mut bytes).map_err(|_| unavailable())?;
        if count == 0 {
            break;
        }
        digest.update(&bytes[..count]);
    }
    if input.limit() != 1 {
        return Err(unavailable());
    }
    Ok(digest.finalize().into())
}

fn unavailable() -> Unkeyable {
    Unkeyable("a recipe file could not be verified for credit".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Duration};

    #[test]
    fn an_empty_optional_layer_has_a_different_revision_from_a_missing_layer() {
        let temp = tempfile::tempdir().unwrap();
        let layer = temp.path().join(fast_gate_config::LOCAL_FILE);
        let until = Instant::now() + Duration::from_secs(5);
        let files = RecipePaths::from([(layer.clone(), ConfigFile::Optional)]);
        let missing = snapshot(&files, until).unwrap();
        fs::write(&layer, b"").unwrap();
        let empty = snapshot(&files, until).unwrap();
        assert_ne!(missing, empty);
        fs::remove_file(&layer).unwrap();
        assert_ne!(empty, snapshot(&files, until).unwrap());
    }

    #[test]
    fn filling_an_empty_local_layer_after_the_second_reload_refuses_credit() {
        use fast_gate_config::{Find, LayerKind, LoadOptions};

        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join(fast_gate_config::PROJECT_FILE);
        let local = temp.path().join(fast_gate_config::LOCAL_FILE);
        fs::write(
            &project,
            "[target.t]\nrunner = \"command\"\ncommand = [\"./command\"]\n",
        )
        .unwrap();
        fs::write(&local, b"").unwrap();
        let options = LoadOptions::files_only(Find::File(project));
        let load = || fast_gate_config::load(&options).unwrap();
        let original = load();
        assert!(
            !original
                .layers
                .iter()
                .any(|layer| layer.kind == LayerKind::Local)
        );
        assert_eq!(
            original.consulted_files.get(&local),
            Some(&ConfigFile::Optional)
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        let same_recipe = || load().tree == original.tree;
        assert!(recheck(&original.consulted_files, None, deadline, same_recipe).is_ok());
        let result = recheck(&original.consulted_files, None, deadline, || {
            let same = same_recipe();
            assert!(same);
            fs::write(&local, "[target.t.audit]\nstrict = true\n").unwrap();
            same
        });
        assert!(result.is_err());
        assert_ne!(load().tree, original.tree);
    }

    #[test]
    fn a_new_ignored_glob_match_after_the_second_reload_refuses_credit() {
        let checkout = tempfile::tempdir().unwrap();
        let root = checkout.path();
        let (options, include) = ignored_include(root);
        let original = fast_gate_config::load(&options).unwrap();
        let includes = original
            .include_globs
            .as_ref()
            .expect("the recursive search");
        let deadline = Instant::now() + Duration::from_secs(5);

        let reload = || {
            let fresh = fast_gate_config::load(&options).unwrap();
            fresh.tree == original.tree
                && fresh.consulted_files == original.consulted_files
                && fresh.include_globs == original.include_globs
        };
        let sample = |reload: &dyn Fn() -> bool| {
            recheck(&original.consulted_files, Some(includes), deadline, reload)
        };
        assert!(sample(&reload).is_ok());
        let result = sample(&|| {
            assert!(reload());
            fs::write(&include, "[target.t.audit]\nstrict = true\n").unwrap();
            true
        });
        assert!(
            result.is_err(),
            "the second sample must take the ordinary route"
        );
        let fresh = fast_gate_config::load(&options).unwrap();
        assert_ne!(fresh.tree, original.tree);
        assert!(fresh.consulted_files.contains_key(&include));
        assert!(
            !fast_gate_git::Repo::open(root)
                .unwrap()
                .file_candidates()
                .unwrap()
                .contains(&"parts/ignored/late.toml".into())
        );
    }

    fn ignored_include(root: &std::path::Path) -> (fast_gate_config::LoadOptions, PathBuf) {
        use fast_gate_config::{Find, LoadOptions};

        assert!(
            std::process::Command::new("/usr/bin/git")
                .args(["init", "-q"])
                .current_dir(root)
                .status()
                .unwrap()
                .success()
        );
        let folder = root.join("parts/ignored");
        fs::create_dir_all(&folder).unwrap();
        fs::write(root.join(".gitignore"), "/parts/ignored/\n").unwrap();
        let project = root.join(fast_gate_config::PROJECT_FILE);
        fs::write(
            &project,
            concat!(
                "[project]\ninclude = [\"parts/**/*.toml\"]\n",
                "[target.t]\nrunner = \"command\"\ncommand = [\"./command\"]\n",
            ),
        )
        .unwrap();
        fs::write(root.join("parts/base.toml"), b"").unwrap();
        (
            LoadOptions::files_only(Find::File(project)),
            folder.join("late.toml"),
        )
    }

    #[test]
    fn restoring_a_recipe_value_changes_its_credit_revision() {
        let temp = tempfile::tempdir().unwrap();
        let layer = temp.path().join("local-config.toml");
        fs::write(&layer, "strict = true").unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        let files = RecipePaths::from([(layer.clone(), ConfigFile::Optional)]);
        let before = snapshot(&files, until).unwrap();
        // Replace the name twice. The final content has the original digest,
        // but the receipt must also compare file identity and ctime.
        let old = File::open(&layer).unwrap();
        let replacement = temp.path().join("replacement.toml");
        fs::write(&replacement, "strict = false").unwrap();
        fs::rename(&replacement, &layer).unwrap();
        fs::write(&replacement, "strict = true").unwrap();
        fs::rename(&replacement, &layer).unwrap();
        assert_ne!(snapshot(&files, until).unwrap(), before);
        drop(old);
    }
}
