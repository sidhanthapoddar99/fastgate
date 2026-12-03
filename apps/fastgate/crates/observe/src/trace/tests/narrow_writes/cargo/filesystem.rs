use super::*;

const UNVERIFIED: &str = "a filesystem query without verified Cargo evidence";
const DESCRIPTOR: &str = "a descriptor filesystem query";
const EXT4: &str =
    "{f_type=EXT2_SUPER_MAGIC, f_bfree=89911, f_fsid={val=[...]}, f_flags=ST_VALID|ST_RELATIME}";

struct Filesystems {
    setup: Setup,
    workspace: PathBuf,
    scratch: PathBuf,
}

impl Filesystems {
    fn new() -> Self {
        let setup = Setup::new();
        let root = setup.home.parent().unwrap();
        let workspace = root.join("workspace");
        let scratch = root.join("build");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&scratch).unwrap();
        fs::write(workspace.join("Cargo.lock"), "").unwrap();
        Self {
            setup,
            workspace,
            scratch,
        }
    }

    fn capture(&self) -> CargoBookkeeping {
        self.setup
            .capture()
            .with_filesystem_paths(Some(&self.workspace), std::slice::from_ref(&self.scratch))
    }

    fn finish(&self, events: &str) -> Result<QuestionLog, Unkeyable> {
        self.setup.finish(events, Some(self.capture()))
    }
}

fn statfs(pid: u32, path: &Path, stat: &str) -> String {
    format!("{pid} statfs(\"{}\", {stat}) = 0\n", path.display())
}

#[test]
fn cargo_filesystem_queries_keep_the_reported_answer() {
    let files = Filesystems::new();
    for path in [
        files.workspace.join("Cargo.lock"),
        files.scratch.clone(),
        files.setup.home.join(".package-cache"),
    ] {
        let log = files.finish(&statfs(1, &path, EXT4)).unwrap();
        let questions = log.questions();
        assert_eq!(questions.len(), 2, "{questions:?}");
        assert_eq!(questions[1].act, Act::FileSystem);
        assert_eq!(
            questions[1].kernel,
            Some(Kernel::FileSystem {
                magic: 0xef53,
                flags: 0x1020,
            }),
        );
    }
}

#[test]
fn cargo_filesystem_queries_on_other_paths_refuse() {
    let files = Filesystems::new();
    for path in [
        files.workspace.join("Cargo.toml"),
        files.scratch.join("../outside"),
        files.workspace.join("nested/Cargo.lock"),
        files.scratch.with_file_name("build-alike"),
    ] {
        assert_eq!(
            files.finish(&statfs(1, &path, EXT4)),
            Err(unsupported(UNVERIFIED))
        );
    }
}

#[test]
fn proc_aliases_cannot_become_authorized_cargo_filesystem_paths() {
    let files = Filesystems::new();
    let lockfile = files.workspace.join("Cargo.lock");
    let root_alias = Path::new("/proc/self/root").join(lockfile.strip_prefix("/").unwrap());
    let cwd_alias = Path::new("/proc/self/cwd/Cargo.lock");
    let chdir = format!("1 chdir(\"{}\") = 0\n", files.workspace.display());
    let results = [
        files.finish(&statfs(1, &root_alias, EXT4)),
        files.finish(&format!("{chdir}{}", statfs(1, cwd_alias, EXT4))),
    ];
    assert_eq!(
        results,
        [Err(unsupported(UNVERIFIED)), Err(unsupported(UNVERIFIED))]
    );
}

#[test]
fn another_process_cannot_receive_cargos_filesystem_answer() {
    let files = Filesystems::new();
    let query = statfs(2, &files.workspace.join("Cargo.lock"), EXT4);
    let events = format!(
        "1 vfork() = 2\n2 execve(\"/usr/bin/sh\", [\"sh\"], 0x0) = 0\n{query}2 +++ exited with 0 +++\n",
    );
    assert_eq!(files.finish(&events), Err(unsupported(UNVERIFIED)));
}

#[test]
fn descriptor_filesystem_queries_refuse() {
    let files = Filesystems::new();
    let lockfile = files.workspace.join("Cargo.lock");
    let events = format!("1 fstatfs(4<{}>, {EXT4}) = 0\n", lockfile.display());
    assert_eq!(files.finish(&events), Err(unsupported(DESCRIPTOR)));
}

#[test]
fn the_report_requires_both_fields_once_and_accepts_numeric_values() {
    let files = Filesystems::new();
    let path = files.workspace.join("Cargo.lock");
    let raw = "{f_type=0x6969, f_bfree=90, f_flags=0x21}";
    let log = files.finish(&statfs(1, &path, raw)).unwrap();
    assert_eq!(
        log.questions()[1].kernel,
        Some(Kernel::FileSystem {
            magic: 0x6969,
            flags: 0x21,
        }),
    );
    for incomplete in [
        "{f_type=0x6969}",
        "{f_flags=0x21}",
        "{f_type=0x6969, f_flags=0x21, f_flags=0x20}",
        "{f_type=UNKNOWN_SUPER_MAGIC, f_flags=0x21}",
    ] {
        assert_eq!(
            files.finish(&statfs(1, &path, incomplete)),
            Err(unsupported(UNVERIFIED)),
        );
    }
}

#[test]
fn a_failed_filesystem_query_keeps_only_its_lookup_error() {
    let files = Filesystems::new();
    let events = "1 statfs(\"/sys/fs/selinux\", 0x1) = -1 ENOENT (No such file or directory)\n";
    let log = files.setup.finish(events, None).unwrap();
    assert_eq!(log.questions()[1].outcome.errno(), Some("ENOENT"));
    assert_eq!(log.questions()[1].kernel, None);
}
