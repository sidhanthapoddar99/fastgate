//! `fastgate uninstall` on an installed copy: the program copied into a folder of a temporary
//! account home, as the installer puts it, with the queue, scratch and RAM folders inside the
//! test's own folder, so nothing of the real account is read or removed.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Copies a program in a process of its own. A child that another test thread forks holds every file
/// that this process has open for writing, and the kernel starts no such file ("Text file busy").
fn copy_program(from: &Path, to: &Path) {
    if cfg!(unix) {
        let done = Command::new("cp").arg(from).arg(to).status();
        assert!(done.expect("cp starts").success(), "{}", to.display());
    } else {
        std::fs::copy(from, to).expect("a copy of the program");
    }
}

struct Installed {
    _dir: tempfile::TempDir,
    base: PathBuf,
    program: PathBuf,
}

impl Installed {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("test directory");
        let base = dir.path().canonicalize().expect("canonical");
        let bin = base.join("home/.local/bin");
        std::fs::create_dir_all(&bin).expect("bin");
        for folder in ["runtime", "scratch", "tmpfs"] {
            std::fs::create_dir(base.join(folder)).expect("runtime folders");
        }
        let program = bin.join(format!("fastgate{}", std::env::consts::EXE_SUFFIX));
        copy_program(env!("CARGO_BIN_EXE_fastgate").as_ref(), &program);
        Self {
            _dir: dir,
            base,
            program,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        let path =
            std::env::join_paths([self.base.join("home/.local/bin"), self.base.join("other")])
                .expect("PATH");
        Command::new(&self.program)
            .args(args)
            .env_clear()
            .env("PATH", path)
            .env("HOME", self.base.join("home"))
            .env("USERPROFILE", self.base.join("home"))
            .env("FASTGATE_PRIVATE_QUEUE", self.base.join("runtime"))
            .env("FG_TEST_RUNTIME", self.base.join("scratch"))
            .env("FASTGATE_TMPFS_DIR", self.base.join("tmpfs"))
            .output()
            .expect("fastgate starts")
    }

    fn json(&self, args: &[&str]) -> (Value, Output) {
        let out = self.run(args);
        let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "{args:?} printed no JSON ({e}):\n{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (doc, out)
    }

    fn at(&self, path: &str) -> PathBuf {
        self.base.join(path)
    }
}

fn listed(doc: &Value) -> Vec<(String, PathBuf)> {
    doc["uninstall"]["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|i| {
            let kind = i["kind"].as_str().expect("kind").to_owned();
            (kind, PathBuf::from(i["path"].as_str().expect("path")))
        })
        .collect()
}

/// The folder of this account's RAM-backed run folders under the test's `FASTGATE_TMPFS_DIR`.
fn ram_folder(t: &Installed) -> PathBuf {
    #[cfg(unix)]
    let uid = rustix::process::geteuid().as_raw();
    #[cfg(windows)]
    let uid = 0;
    t.at(&format!("tmpfs/.fastgate-{uid}"))
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// What one installed account holds before uninstall: the home `home init` made, a project's own
/// files, the queue, one scratch folder each platform names, a RAM folder and a second copy.
struct Layout {
    home: PathBuf,
    project: PathBuf,
    scratch: [PathBuf; 2],
    ram: PathBuf,
}

fn lay_out(t: &Installed) -> Layout {
    let init = t.run(&["home", "init"]);
    let stderr = String::from_utf8_lossy(&init.stderr);
    assert!(init.status.success(), "{stderr}");
    let home = t.at("home/.fastgate");
    assert!(home.join("VERSION").is_file());
    let project = t.at("home/project");
    std::fs::create_dir_all(project.join(".fastgate/boundaries")).expect("project");
    fastgate_workspace::config::migrate::write_test_project(
        project.join("fastgate.toml"),
        "[project]\nid = \"p\"\n",
    )
    .expect("config");
    std::fs::create_dir_all(t.at("runtime/fastgate/queue")).expect("queue folder");
    let scratch = [
        t.at("scratch/fastgate/scratch"),
        t.at("scratch/fastgate-run-left"),
    ];
    for folder in &scratch {
        std::fs::create_dir_all(folder).expect("scratch");
    }
    let ram = ram_folder(t);
    std::fs::create_dir_all(ram.join("run-left")).expect("RAM folder");
    std::fs::create_dir(t.at("other")).expect("other");
    copy_program(&t.program, &t.at("other/fastgate"));
    Layout {
        home,
        project,
        scratch,
        ram,
    }
}

fn dry_run_lists_and_keeps(t: &Installed, l: &Layout) {
    let (doc, out) = t.json(&["uninstall", "--dry-run", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{doc:#}");
    assert_eq!(doc["uninstall"]["result"], "listed");
    let items = listed(&doc);
    assert!(
        items.contains(&("home".into(), l.home.clone())),
        "{items:?}"
    );
    assert!(items.contains(&("queue".into(), t.at("runtime/fastgate/queue"))));
    let last = items.last().expect("an item");
    assert_eq!(last.0, "program");
    assert_eq!(canonical(&last.1), t.program);
    let left = doc["uninstall"]["left"].to_string();
    assert!(left.contains("another fastgate on PATH"), "{left}");
    assert!(
        t.program.exists() && l.home.exists(),
        "a dry run removes nothing"
    );
}

fn no_yes_removes_nothing(t: &Installed, l: &Layout) {
    let asked = t.run(&["uninstall"]);
    assert_eq!(asked.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&asked.stderr).contains("FG1024"));
    assert!(
        t.program.exists() && l.home.exists(),
        "no yes, nothing removed"
    );
}

fn yes_removes_all_it_listed(t: &Installed, l: &Layout) {
    let (doc, out) = t.json(&["uninstall", "--yes", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{doc:#}");
    assert_eq!(doc["uninstall"]["result"], "removed");
    for (kind, path) in listed(&doc) {
        assert!(!path.exists(), "{kind} {} is still there", path.display());
    }
    assert!(!l.home.exists() && !t.program.exists());
    let gone = l.scratch.iter().filter(|f| !f.exists()).count();
    assert_eq!(
        gone, 1,
        "the platform's own scratch folder goes: {:?}",
        l.scratch
    );
    let linux = cfg!(target_os = "linux");
    assert_eq!(l.ram.exists(), !linux, "only Linux has RAM folders");
}

fn what_is_not_fastgates_stays(t: &Installed, l: &Layout) {
    assert!(
        l.project.join("fastgate.toml").is_file(),
        "a project's files stay"
    );
    assert!(l.project.join(".fastgate/boundaries").is_dir());
    assert!(t.at("other/fastgate").is_file(), "another copy stays");
    assert!(t.at("home").is_dir(), "the account's home stays");
}

#[test]
fn uninstall_lists_asks_and_then_removes_the_home_the_queue_scratch_and_the_program() {
    let t = Installed::new();
    let layout = lay_out(&t);
    dry_run_lists_and_keeps(&t, &layout);
    no_yes_removes_nothing(&t, &layout);
    yes_removes_all_it_listed(&t, &layout);
    what_is_not_fastgates_stays(&t, &layout);
}
