//! A script watches a different Git file in each worktree. Only its result
//! can show whether the two builds have the same inputs to compilation.

mod routing;

use super::{CARGO, CHECK, Project, own};
use crate::common::{assert_reused, commit, document, git};
use std::fs;
use std::path::PathBuf;

const WATCH: &str = r#"
use std::{env,fs,path::PathBuf};
fn main() {
    let file = fs::read_to_string(".git").unwrap();
    let dir = PathBuf::from(file.trim().strip_prefix("gitdir: ").unwrap());
    println!("cargo:rerun-if-changed=.git");
    println!("cargo:rerun-if-changed={}", dir.join("HEAD").display());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let ignored = fs::read_to_string("secret-input").unwrap();
    let common = dir.join(fs::read_to_string(dir.join("commondir")).unwrap().trim());
    let head = fs::read_to_string(dir.join("HEAD")).unwrap();
    let branch = head.trim().strip_prefix("ref: ").unwrap();
    let commit = fs::read_to_string(common.join(branch)).unwrap();
    println!("cargo:rustc-env=COMMIT={commit}");
"#;

struct Pair {
    project: Project,
    _parent: tempfile::TempDir,
    b: PathBuf,
}

impl Pair {
    fn new(body: &str) -> Self {
        Self::with(CARGO, body)
    }

    fn with(config: &str, body: &str) -> Self {
        Self::checkouts(config, WATCH, body, false, false)
    }

    fn checkouts(config: &str, script: &str, body: &str, main: bool, packed: bool) -> Self {
        let project = Project::cargo(config);
        project.write(".gitignore", "/target\n/secret-input\n");
        project.write("build.rs", &format!("{script}\n{body}\n}}\n"));
        commit(project.root(), "Watch the worktree's own HEAD");
        let parent = tempfile::tempdir().unwrap();
        let [a, b] = ["one", "two"].map(|name| {
            let dir = parent.path().join(name);
            let path = dir.to_str().unwrap();
            git(project.root(), &["worktree", "add", "-qb", name, path]);
            fs::write(
                project.git.join("worktrees").join(name).join("extra"),
                "same",
            )
            .unwrap();
            fs::write(dir.join("secret-input"), "same").unwrap();
            dir
        });
        if packed {
            git(project.root(), &["pack-refs", "--all", "--prune"]);
        }
        let a = if main {
            fs::write(project.root().join("secret-input"), "same").unwrap();
            project.root().to_path_buf()
        } else {
            a
        };
        let first = project.run_in(&a);
        assert_eq!(
            own(&first)["build_placement"],
            if main { "disk" } else { "lane" },
            "{first}"
        );
        assert_reused(&project.run_in(&a), &[CHECK]);
        Self {
            project,
            _parent: parent,
            b,
        }
    }

    fn different(&self) {
        let report = self.project.run_in(&self.b);
        assert_eq!(own(&report)["cache"]["state"], "fresh", "{report}");
        assert_eq!(self.project.ran(), 2);
    }
}

#[test]
fn script_worktrees_share_a_commit_but_cargo_runs_the_script_here_first() {
    let pair = Pair::new(r#"fs::write(out.join("answer"), ignored).unwrap();"#);
    assert_reused(&pair.project.run_in(&pair.b), &[CHECK]);
    assert_eq!(pair.project.ran(), 1);
    assert_reused(&pair.project.run_in(&pair.b), &[CHECK]);
}

#[test]
fn script_worktrees_preserve_branch_and_generated_file_evidence() {
    let branch = Pair::new(r#"println!("cargo:rustc-env=BRANCH={branch}");"#);
    branch.different();
    for body in [
        r#"fs::write(out.join("value"), ignored).unwrap();"#,
        r#"if ignored != "same" { fs::write(out.join("extra"), "").unwrap(); }"#,
        r#"if ignored == "same" { fs::write(out.join("extra"), "").unwrap(); }"#,
        r#"println!("cargo:rustc-env=VALUE={ignored}");"#,
        r#"println!("cargo:rustc-env=NOW={:?}", std::time::SystemTime::now());"#,
        r#"fs::write(out.join("where"), env::var("CARGO_MANIFEST_DIR").unwrap()).unwrap();"#,
        r#"println!("cargo:rustc-env=POINTER={file}");"#,
    ] {
        let pair = Pair::new(body);
        fs::write(pair.b.join("secret-input"), "other").unwrap();
        pair.different();
    }
}

#[test]
fn script_worktrees_do_not_reuse_an_answer_after_a_failed_script() {
    let pair = Pair::new(r#"assert_eq!(ignored, "same");"#);
    fs::write(pair.b.join("secret-input"), "different").unwrap();
    let mut cmd = pair.project.sample.kept_command();
    let out = cmd.current_dir(&pair.b).args(["run", "--json", CHECK]);
    let (report, exit) = document(&out.output().unwrap());
    assert_ne!(exit, 0, "{report}");
    assert_eq!(pair.project.ran(), 1);
}

#[test]
fn script_worktrees_support_the_default_test_profile() {
    let config = CARGO.replace("unit:\n    programs: [lib]", "unit: {}");
    let pair = Pair::with(&config, "");
    assert_reused(&pair.project.run_in(&pair.b), &[CHECK]);
}

#[test]
fn script_worktrees_keep_cargos_unwatched_output_after_the_first_build() {
    let pair = Pair::new(
        r#"
        let count = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
        let marker = count.join("target/ran-script");
        if marker.exists() { panic!("the undeclared input did not ask for a rerun"); }
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(marker, ignored).unwrap();"#,
    );
    assert_reused(&pair.project.run_in(&pair.b), &[CHECK]);
    let marker = pair.b.join("target/ran-script");
    assert_eq!(fs::read_to_string(&marker).unwrap(), "same");
    fs::write(pair.b.join("secret-input"), "other").unwrap();
    pair.project.run_in(&pair.b);
    assert_eq!(fs::read_to_string(marker).unwrap(), "same");
}

#[test]
fn script_worktrees_recheck_a_declared_input_and_a_new_commit() {
    let pair = Pair::new(
        r#"println!("cargo:rerun-if-changed=secret-input");
        println!("cargo:rustc-env=VALUE={ignored}");"#,
    );
    assert_reused(&pair.project.run_in(&pair.b), &[CHECK]);
    fs::write(pair.b.join("secret-input"), "other").unwrap();
    pair.different();
    let other = Pair::new("");
    git(
        &other.b,
        &["commit", "--allow-empty", "-qm", "Advance the branch"],
    );
    other.different();
}

#[test]
fn script_worktrees_recreated_at_the_same_path_have_to_run_the_script() {
    let pair = Pair::new(r#"fs::write(out.join("answer"), ignored).unwrap();"#);
    assert_reused(&pair.project.run_in(&pair.b), &[CHECK]);
    let path = pair.b.to_str().unwrap();
    git(
        pair.project.root(),
        &["worktree", "remove", "--force", path],
    );
    git(pair.project.root(), &["worktree", "add", "-q", path, "two"]);
    fs::write(pair.b.join("secret-input"), "new").unwrap();
    pair.different();
}

#[test]
fn script_worktrees_compare_declared_environment_and_new_tags() {
    let pair = Pair::new(
        r#"println!("cargo:rerun-if-env-changed=PROOF_VALUE");
        println!("cargo:rustc-env=VALUE={:?}", env::var("PROOF_VALUE"));"#,
    );
    let mut command = pair.project.sample.kept_command();
    let out = command
        .current_dir(&pair.b)
        .env("PROOF_VALUE", "changed")
        .args(["run", "--json", CHECK])
        .output()
        .unwrap();
    let (report, exit) = document(&out);
    assert_eq!(exit, 0, "{report}");
    assert_eq!(own(&report)["cache"]["state"], "fresh", "{report}");
    let tagged = Pair::new(
        r#"println!("cargo:rustc-env=TAG={}",common.join("refs/tags/sample").exists());"#,
    );
    git(&tagged.b, &["tag", "sample"]);
    tagged.different();
}

#[test]
fn script_worktrees_recreated_producer_does_not_inherit_an_old_execution() {
    let pair = Pair::new(
        r#"fs::create_dir_all("target").unwrap();
        fs::write("target/ran-script", "ran").unwrap();"#,
    );
    let tree = pair.b.with_file_name("one");
    let path = tree.to_str().unwrap();
    git(
        pair.project.root(),
        &["worktree", "remove", "--force", path],
    );
    git(pair.project.root(), &["worktree", "add", "-q", path, "one"]);
    fs::write(tree.join("secret-input"), "same").unwrap();
    pair.project.run_in(&tree);
    assert!(tree.join("target/ran-script").is_file());
}

#[test]
fn script_worktrees_require_another_execution_after_the_lane_is_emptied() {
    let pair = Pair::new(r#"fs::write(out.join("answer"), ignored).unwrap();"#);
    assert_reused(&pair.project.run_in(&pair.b), &[CHECK]);
    let cache = pair.project.sample.home.path().join("fastgate/cache");
    let state = fs::read_dir(cache)
        .unwrap()
        .map(|entry| entry.unwrap().path().join("lanes/1/state.json"))
        .find(|path| path.is_file())
        .unwrap();
    fs::remove_file(state).unwrap();
    fs::write(pair.b.join("secret-input"), "new").unwrap();
    pair.different();
}

#[test]
fn script_worktrees_recheck_the_pointer_after_a_build_script_changes_it() {
    let pair = Pair::new(
        r#"
        if branch.ends_with("/two") && !std::path::Path::new("target/pointer").exists() {
            fs::create_dir_all("target").unwrap();
            fs::rename(".git", "target/pointer").unwrap();
            std::os::unix::fs::symlink("target/pointer", ".git").unwrap();
        }"#,
    );
    let mut command = pair.project.sample.kept_command();
    let out = command
        .current_dir(&pair.b)
        .args(["run", "--json", CHECK])
        .output()
        .unwrap();
    let (report, exit) = document(&out);
    assert!(pair.b.join(".git").is_symlink());
    assert!(
        exit != 0 || own(&report)["cache"]["state"] == "fresh",
        "{report}"
    );
}
