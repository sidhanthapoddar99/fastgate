//! Lists the files below a folder, from the disk or from Git, and says which paths a build writes.

use fastgate_base::fs::file;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Where a build writes.
#[derive(Default)]
pub(in crate::stale_guard) struct Outputs {
    /// The target folder and the build folder.
    pub dirs: Vec<PathBuf>,
    /// The folder each build script of this build wrote to. The script's own unit answers for what
    /// is there. Anything else in an output folder, such as a schema some script wrote to
    /// `target/`, is an input like any other.
    pub scripts: BTreeSet<PathBuf>,
}

impl Outputs {
    /// Holds each of `dirs` as it is named and as it resolves, also one that the build will make.
    pub(in crate::stale_guard) fn in_dirs(dirs: [&Path; 2]) -> Self {
        let resolve = |dir: &Path| fastgate_base::path::canonical(dir).ok();
        let resolved = |dir: &Path| {
            resolve(dir).or_else(|| Some(resolve(dir.parent()?)?.join(dir.file_name()?)))
        };
        let both = dirs.map(|dir| [Some(dir.to_path_buf()), resolved(dir)]);
        let mut dirs: Vec<PathBuf> = both.into_iter().flatten().flatten().collect();
        dirs.sort();
        dirs.dedup();
        Self {
            dirs,
            scripts: BTreeSet::new(),
        }
    }

    /// Whether `path`, which has no `..`, lies in an output folder.
    pub(super) fn hold(&self, path: &Path) -> bool {
        in_output(path, &self.dirs)
    }

    /// Whether a build script of this build wrote `path`.
    pub(super) fn made(&self, path: &Path) -> bool {
        path.ancestors().any(|dir| self.scripts.contains(dir))
    }
}

/// Adds every path below `root`, through links too, as the disk holds it now. A folder that cannot
/// be read adds only itself, and a link back to a folder above it only its own path. An output
/// folder on the way adds nothing below it. When `root` itself lies in one, all of it counts but
/// what a build script of this build made.
pub(in crate::stale_guard) fn walk_dir_entries(
    root: &Path,
    outputs: &Outputs,
    out: &mut BTreeSet<PathBuf>,
) {
    let real = fastgate_base::path::canonical(root).unwrap_or_else(|_| root.to_path_buf());
    if outputs.dirs.contains(&real) {
        return;
    }
    let inside = outputs.hold(&real);
    let skip = |real: &Path| {
        if inside {
            outputs.made(real)
        } else {
            outputs.hold(real)
        }
    };
    walk((root, &real), &skip, &mut Vec::new(), out);
}

/// Adds what the folder `dir`, which is at `real` once its links are followed, holds.
fn walk(
    (dir, real): (&Path, &Path),
    skip: &dyn Fn(&Path) -> bool,
    above: &mut Vec<file::FileId>,
    out: &mut BTreeSet<PathBuf>,
) {
    let Ok(id) = fs::metadata(dir).and_then(|meta| file::id_with_metadata(dir, &meta)) else {
        return;
    };
    if above.contains(&id) {
        return;
    }
    above.push(id);
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        // A record holds its paths as text.
        if entry.file_name() == ".git" || path.to_str().is_none() {
            continue;
        }
        let is_link = entry.file_type().is_ok_and(|kind| kind.is_symlink());
        let mut real = real.join(entry.file_name());
        if is_link && let Ok(target) = fastgate_base::path::canonical(&path) {
            real = target;
        }
        let skipped = skip(&real);
        if skipped && !is_link {
            continue;
        }
        if !skipped && path.is_dir() {
            walk((&path, &real), skip, above, out);
        }
        out.insert(path);
    }
    above.pop();
}

/// One file of a Git worktree that Git does not ignore.
pub(in crate::stale_guard) struct Listed {
    pub path: PathBuf,
    /// What is at `path` itself, a link not followed.
    pub meta: Option<fs::Metadata>,
    /// Whether the file is in Git's index.
    pub tracked: bool,
}

/// Lists all non-ignored files in `repo_top` via `git ls-files`, descending into nested Git
/// repositories (submodules). Each repository is listed from its own folder and index, never from
/// a `GIT_DIR` or `GIT_INDEX_FILE` that a calling hook passed down, which would list another tree.
pub(in crate::stale_guard) fn list_git_files(repo_top: &Path) -> Result<Vec<Listed>, String> {
    let mut out = Vec::new();
    let mut visited_repos = std::collections::HashSet::new();
    let mut queue = vec![repo_top.to_path_buf()];
    while let Some(repo) = queue.pop() {
        let canon = fastgate_base::path::canonical(&repo).unwrap_or_else(|_| repo.clone());
        if !visited_repos.insert(canon) {
            continue;
        }
        let mut cmd = fastgate_workspace::git::command(&repo)
            .map_err(|why| format!("could not run git ls-files in {}: {why}", repo.display()))?;
        cmd.args([
            "ls-files",
            "-t",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
        let output = fastgate_base::started::asking(|| fastgate_base::launch::output(&mut cmd))
            .map_err(|why| format!("could not run git ls-files in {}: {why}", repo.display()))?;
        if !output.status.success() {
            return Err(format!("git ls-files failed in {}", repo.display()));
        }
        for raw in output.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
            // One letter for the file's state, `?` outside the index, then a space and the path.
            let Some((state, rel)) = std::str::from_utf8(raw)
                .ok()
                .and_then(|line| line.split_once(' '))
            else {
                continue;
            };
            let path = repo.join(rel);
            let meta = fs::symlink_metadata(&path).ok();
            if meta.as_ref().is_some_and(fs::Metadata::is_dir) && path.join(".git").exists() {
                queue.push(path);
                continue;
            }
            out.push(Listed {
                path,
                meta,
                tracked: state != "?",
            });
        }
    }
    Ok(out)
}

/// Whether `path`, which has no `..`, lies in an output folder.
pub(in crate::stale_guard) fn in_output(path: &Path, output_dirs: &[PathBuf]) -> bool {
    output_dirs.iter().any(|dir| path.starts_with(dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD: &str = "FG_TEST_CHILD";

    fn git(dir: &Path, args: &[&str]) {
        let status = fastgate_base::test_git::command(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// A new repository at `dir` with `file` in its index.
    fn repo(dir: &Path, file: &str) {
        fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q"]);
        fs::write(dir.join(file), "one\n").unwrap();
        git(dir, &["add", file]);
    }

    /// Runs the test `name` again in a child of this test binary with `vars` added, because a
    /// test cannot change its own process's variables safely. Says how the child failed.
    fn in_child(name: &str, vars: &[(&str, &Path)]) -> Option<String> {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .env(CHILD, "1")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .envs(vars.iter().map(|(var, value)| (var, value.as_os_str())))
            .args([name, "--exact", "--nocapture", "--test-threads=1"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let passed = out.status.success() && stdout.contains("1 passed");
        let stderr = String::from_utf8_lossy(&out.stderr);
        (!passed).then(|| format!("{vars:?}:\n{stdout}\n{stderr}"))
    }

    /// A hook passes `GIT_DIR` or `GIT_INDEX_FILE` of its own repository down. The listing of
    /// another repository, and of the one nested in it, still reads each one's own index.
    #[test]
    fn a_callers_git_variables_never_list_another_repository() {
        const NAME: &str = "stale_guard::inputs::walk::tests::\
                            a_callers_git_variables_never_list_another_repository";
        if std::env::var_os(CHILD).is_some() {
            let top = PathBuf::from(std::env::var_os("FG_TEST_TOP").unwrap());
            let listed = list_git_files(&top).unwrap();
            let mut names: Vec<_> = listed
                .iter()
                .map(|file| {
                    let name = file.path.strip_prefix(&top).unwrap().display();
                    format!("{name} {}", file.tracked)
                })
                .collect();
            names.sort();
            assert_eq!(names, ["b.txt true", "nested/n.txt true"]);
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other");
        let top = dir.path().join("top");
        repo(&other, "a.txt");
        repo(&top, "b.txt");
        repo(&top.join("nested"), "n.txt");
        let (git_dir, index) = (other.join(".git"), other.join(".git/index"));
        let failed: Vec<_> = [("GIT_DIR", &*git_dir), ("GIT_INDEX_FILE", &*index)]
            .into_iter()
            .filter_map(|var| in_child(NAME, &[("FG_TEST_TOP", &top), var]))
            .collect();
        assert!(failed.is_empty(), "{}", failed.join("\n"));
    }

    fn below(root: &Path, outputs: &Outputs) -> Vec<String> {
        let mut out = BTreeSet::new();
        walk_dir_entries(root, outputs, &mut out);
        out.iter()
            .map(|path| path.strip_prefix(root).unwrap().display().to_string())
            .collect()
    }

    #[test]
    fn a_walk_has_no_limit_and_ends_at_a_link_back() {
        let none = Outputs {
            dirs: Vec::new(),
            scripts: BTreeSet::new(),
        };
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("many")).unwrap();
        for i in 0..10_001 {
            fs::write(dir.path().join(format!("many/f{i}")), "").unwrap();
        }
        assert_eq!(below(dir.path(), &none).len(), 10_002);

        #[cfg(unix)]
        {
            let looped = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink("..", {
                fs::create_dir(looped.path().join("a")).unwrap();
                looped.path().join("a/back")
            })
            .unwrap();
            assert_eq!(below(looped.path(), &none), ["a", "a/back"]);
        }
    }

    #[test]
    fn only_what_this_builds_scripts_wrote_is_left_out_inside_an_output_folder() {
        let dir = tempfile::tempdir().unwrap();
        let target = fs::canonicalize(dir.path()).unwrap().join("target");
        for path in [
            "debug/.cargo-lock",
            "debug/build/ours/out/gen.rs",
            "debug/build/other/out/gen.rs",
            "generated/schema.json",
        ] {
            fs::create_dir_all(target.join(path).parent().unwrap()).unwrap();
            fs::write(target.join(path), "").unwrap();
        }
        let outputs = Outputs {
            dirs: vec![target.clone()],
            scripts: BTreeSet::from([target.join("debug/build/ours/out")]),
        };
        assert_eq!(
            below(&target.join("debug"), &outputs),
            [
                ".cargo-lock",
                "build",
                "build/other",
                "build/other/out",
                "build/other/out/gen.rs",
                "build/ours"
            ]
        );
        assert_eq!(below(&target.join("generated"), &outputs), ["schema.json"]);
        // A walk of the output folder itself or from above it leaves all of it out, through a
        // link too.
        assert!(below(&target, &outputs).is_empty());
        let root = target.parent().unwrap();
        fs::write(root.join("Cargo.toml"), "").unwrap();
        #[cfg(unix)]
        {
            fs::create_dir(root.join("a")).unwrap();
            std::os::unix::fs::symlink("..", root.join("a/up")).unwrap();
            std::os::unix::fs::symlink("../target", root.join("a/output")).unwrap();
            assert_eq!(
                below(&root.join("a"), &outputs),
                ["output", "up", "up/Cargo.toml", "up/a"]
            );
            fs::remove_dir_all(root.join("a")).unwrap();
        }
        assert_eq!(below(root, &outputs), ["Cargo.toml"]);
    }
}
