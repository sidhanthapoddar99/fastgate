//! Build the standard two-commit sample once. Each case gets a writable byte copy of the
//! repository, index and worktree with independent inodes.

use fastgate_workspace::config::test_project;
use std::{fs, io, path::Path, path::PathBuf, sync::OnceLock};

/// One boundary with the check `all.t`.
pub(super) const CONFIG: &[(&str, &str)] = &[(
    "boundaries/all.yaml",
    "paths: ['**']\ncustom:\n  t: { type: test, run: ['true'], reads: [] }\n",
)];
const IGNORE: &str = ".git-fixture-home/\n/logs/\n";

pub(super) fn populate(dir: &Path) {
    static TEMPLATE: OnceLock<PathBuf> = OnceLock::new();
    let source = TEMPLATE.get_or_init(|| template(Path::new(env!("CARGO_TARGET_TMPDIR"))));
    copy_tree(source, dir).expect("copy the private sample repository");
}

pub(crate) fn populate_with_fresh_template(dir: &Path, base: &Path) {
    copy_tree(&template(base), dir).expect("copy a freshly initialized sample repository");
}

fn template(base: &Path) -> PathBuf {
    let inputs = [
        include_bytes!("sample_repo.rs").as_slice(),
        include_bytes!("mod.rs").as_slice(),
    ];
    let key = crate::common::digest(&inputs.concat());
    let published = base.join(format!("sample-repo-{key}"));
    if !published.is_dir() {
        publish(base, &published);
    }
    published
}

fn publish(base: &Path, published: &Path) {
    fs::create_dir_all(base).expect("create the fixture output directory");
    let lock = fs::File::options()
        .create(true)
        .append(true)
        .open(published.with_extension("lock"))
        .expect("open the sample template lock");
    lock.lock().expect("lock the sample template");
    if published.is_dir() {
        return;
    }
    let staging = tempfile::tempdir_in(base).expect("stage the sample template");
    let repo = staging.path().join("repo");
    fs::create_dir(&repo).expect("create the sample template");
    initialize(&repo);
    fs::rename(repo, published).expect("publish the complete sample template");
}

fn initialize(dir: &Path) {
    test_project::write(dir, CONFIG);
    fs::write(dir.join(".gitignore"), IGNORE).expect("write ignore file");
    super::git(dir, &["init", "-q", "-b", "main"]);
    let settings = dir.join(".fastgate-settings");
    fs::create_dir(&settings).expect("machine settings directory");
    fs::write(
        settings.join("fastgate.yaml"),
        "checks:\n  parallel: true\n",
    )
    .expect("machine settings sample");
    fs::write(dir.join(".git/info/exclude"), ".fastgate-settings/\n")
        .expect("ignore the machine settings sample");
    super::git(dir, &["add", "-A"]);
    super::git(dir, &["commit", "-q", "-m", "sample"]);
    // HEAD~1 sees a change to an already tracked file, and main sees no changes.
    fs::write(dir.join(".gitignore"), format!("{IGNORE}# kept\n")).expect("edit ignore file");
    super::git(dir, &["commit", "-q", "-a", "-m", "edit .gitignore"]);
}

fn copy_tree(source: &Path, destination: &Path) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = destination.join(entry.file_name());
        if kind.is_dir() {
            fs::create_dir(&target)?;
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "unexpected entry in the sample template: {}",
                    entry.path().display()
                ),
            ));
        }
    }
    Ok(())
}
