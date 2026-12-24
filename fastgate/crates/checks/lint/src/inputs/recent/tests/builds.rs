//! Cargo's build folder, where a test run beside the check writes.

use super::*;

/// A checkout with a Git-ignored build folder `target` that Cargo made. Every stamp in it is older
/// than the window, so only what a test does later counts.
pub(super) struct Build {
    _dir: tempfile::TempDir,
    pub(super) root: PathBuf,
}

impl Build {
    pub(super) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let build = Self { _dir: dir, root };
        build.git(&["init", "-q"]);
        build.write(".gitignore", "target/\n");
        build.write("src/lib.rs", "");
        build.write("target/.rustc_info.json", "{}");
        build.write("target/debug/app.d", "");
        build.write("target/gen/deep/types.ts", "");
        build
    }

    pub(super) fn git(&self, args: &[&str]) {
        let ran = fastgate_workspace::git::run_git(&self.root, args, &[]);
        ran.unwrap();
    }

    pub(super) fn write(&self, name: &str, text: &str) {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Whether the scan passes when `change` is made after the window's start. The window goes to
    /// another process and back, as a worker's does.
    fn holds(&self, rules: &str, inputs: &[&str], change: impl FnOnce(&Self)) -> io::Result<bool> {
        let left_out = match rules {
            "" => declared(&self.root, &[]),
            rules => declared(&self.root, &[(".fastignore", rules)]),
        };
        self.holds_with(left_out, inputs, change)
    }

    pub(super) fn holds_with(
        &self,
        left_out: LeftOut,
        inputs: &[&str],
        change: impl FnOnce(&Self),
    ) -> io::Result<bool> {
        let start = self.quiet();
        change(self);
        let sent = serde_json::to_vec(&window(start, left_out)).unwrap();
        let window: Window = serde_json::from_slice(&sent).unwrap();
        let inputs: Vec<_> = inputs.iter().map(|name| self.root.join(name)).collect();
        let inputs: Vec<_> = inputs.iter().map(PathBuf::as_path).collect();
        let mut roots = Roots::default();
        roots.tree(self.root.clone());
        window.verify(&roots, &[], &inputs)
    }

    /// A window start that every stamp so far lies before, and every later one does not.
    fn quiet(&self) -> (i64, i64) {
        let probe = self._dir.path().join(".git/probe");
        let at = |text: &str| {
            fs::write(&probe, text).unwrap();
            stamp(&statat(CWD, &probe, AtFlags::SYMLINK_NOFOLLOW).unwrap())
        };
        let last = at("last");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let now = at("now");
            if now > last {
                return now;
            }
            assert!(std::time::Instant::now() < deadline, "the clock stalled");
            std::thread::yield_now();
        }
    }
}

/// The path that a refused change names, relative to the checkout.
pub(super) fn refused(build: &Build, held: io::Result<bool>) -> PathBuf {
    let why = held.expect_err("the change stops the check");
    assert_eq!(why.kind(), io::ErrorKind::InvalidData, "{why}");
    let path = failed_at(&why).expect("a path").to_owned();
    path.strip_prefix(&build.root).unwrap().to_owned()
}

fn a_run_builds(build: &Build) {
    build.write("target/.fastgate-build-guard/u-1.rec", "fastgate's");
    build.write("target/debug/app.d", "Cargo's");
    build.write("target/release/app.d", "Cargo's");
}

#[test]
fn what_a_run_builds_is_no_change() {
    let build = Build::new();
    assert!(!build.holds("", &[], a_run_builds).unwrap());
    let member = Build::new();
    member.write("tool/target/.rustc_info.json", "{}");
    let deeper = |build: &Build| build.write("tool/target/debug/x", "");
    assert!(!member.holds("", &[], deeper).unwrap(), "at any depth");
    let nested = Build::new();
    nested.write("tmp/one/.rustc_info.json", "{}");
    nested.write(".gitignore", "/target\n/tmp\n");
    let inside = |build: &Build| build.write("tmp/one/debug/x", "");
    assert!(
        !nested.holds("", &[], inside).unwrap(),
        "in an ignored folder"
    );
}

#[test]
fn a_change_outside_the_build_folder_still_stops_the_check() {
    let build = Build::new();
    let held = build.holds("", &[], |build| {
        a_run_builds(build);
        build.write("src/lib.rs", "an edit");
    });
    assert_eq!(refused(&build, held), Path::new("src/lib.rs"));
}

#[test]
fn a_folder_without_cargos_file_is_scanned() {
    let build = Build::new();
    fs::remove_file(build.root.join("target/.rustc_info.json")).unwrap();
    let held = build.holds("", &[], |build| build.write("target/debug/app.d", "new"));
    assert_eq!(refused(&build, held), Path::new("target/debug/app.d"));
}

#[test]
fn the_folder_that_the_check_builds_in_needs_no_file_of_cargo() {
    let build = Build::new();
    fs::remove_file(build.root.join("target/.rustc_info.json")).unwrap();
    let left_out = || declared(&build.root, &[]).building_in([build.root.join("target")]);
    let held = build.holds_with(left_out(), &[], a_run_builds);
    assert!(!held.unwrap());
    // A file that a tool names in it still counts, and so does the rest of the checkout.
    for (inputs, name) in [
        (
            &["target/gen/deep/types.ts"][..],
            "target/gen/deep/types.ts",
        ),
        (&[], "src/lib.rs"),
    ] {
        let held = build.holds_with(left_out(), inputs, |build| build.write(name, "an edit"));
        assert_eq!(refused(&build, held), Path::new(name));
    }
    build.write(".gitignore", "");
    let held = build.holds_with(left_out(), &[], |build| {
        build.write("target/debug/app.d", "new")
    });
    assert_eq!(refused(&build, held), Path::new("target/debug/app.d"));
}

#[test]
fn a_build_folder_that_git_tracks_a_file_in_is_scanned() {
    let build = Build::new();
    build.git(&["add", "-f", "target/gen/deep/types.ts"]);
    let held = build.holds("", &[], |build| build.write("target/debug/app.d", "new"));
    assert_eq!(refused(&build, held), Path::new("target/debug/app.d"));
}

#[test]
fn a_declared_folder_is_left_out_even_if_git_tracks_a_file_in_it() {
    let build = Build::new();
    build.write("data/README", "a tracked file");
    build.git(&["add", "data/README"]);
    let change = |build: &Build| build.write("data/base", "new");
    assert!(!build.holds("/data/", &[], change).unwrap());
    let held = build.holds("", &[], |build| build.write("data/base", "newer"));
    assert_eq!(refused(&build, held), Path::new("data/base"));
}

#[test]
fn a_build_folder_that_git_does_not_ignore_is_scanned() {
    let build = Build::new();
    build.write(".gitignore", "");
    let held = build.holds("", &[], |build| build.write("target/debug/app.d", "new"));
    assert_eq!(refused(&build, held), Path::new("target/debug/app.d"));
}

#[test]
fn a_build_folder_that_git_ignores_only_in_part_is_scanned() {
    for rules in ["*.json\n", "target/*\n", "target/*\n!target/new/\n"] {
        let build = Build::new();
        for file in ["target/debug/app.d", "target/gen/deep/types.ts"] {
            fs::remove_file(build.root.join(file)).unwrap();
        }
        build.write(".gitignore", rules);
        // It is gone before the scan, and only its folder still shows it.
        let held = build.holds("", &[], |build| {
            build.write("target/new", "read by the tool");
            fs::remove_file(build.root.join("target/new")).unwrap();
        });
        assert_eq!(refused(&build, held), Path::new("target"), "{rules}");
    }
}

#[test]
fn a_build_folder_that_the_project_keeps_is_scanned() {
    let build = Build::new();
    let change = |build: &Build| build.write("target/debug/app.d", "new");
    let held = build.holds("!/target/", &[], change);
    assert_eq!(refused(&build, held), Path::new("target/debug/app.d"));
}

#[test]
fn a_named_input_in_the_build_folder_still_counts() {
    let input = "target/gen/deep/types.ts";
    let build = Build::new();
    let held = build.holds("", &[input], a_run_builds);
    assert!(!held.unwrap(), "the input did not change");

    let build = Build::new();
    let held = build.holds("", &[input], |build| build.write(input, "new"));
    assert_eq!(refused(&build, held), Path::new(input));

    // The same file, reached through another folder.
    let build = Build::new();
    let held = build.holds("", &[input], |build| {
        let at = |name: &str| build.root.join(name);
        fs::rename(at("target/gen/deep"), at("target/gen/aside")).unwrap();
        fs::create_dir(at("target/gen/deep")).unwrap();
        fs::rename(at("target/gen/aside/types.ts"), at(input)).unwrap();
    });
    assert!(refused(&build, held).starts_with("target/gen"));
}

#[test]
fn a_named_input_counts_when_the_tool_names_the_checkout_through_a_link() {
    let build = Build::new();
    let beside = tempfile::tempdir().unwrap();
    let link = beside.path().join("checkout");
    symlink(&build.root, &link).unwrap();
    let input = link.join("target/gen/deep/types.ts");
    let held = build.holds("", &[input.to_str().unwrap()], |build| {
        build.write("target/gen/deep/types.ts", "new");
    });
    assert_eq!(refused(&build, held), Path::new("target/gen/deep/types.ts"));
}

#[test]
fn a_link_into_the_build_folder_is_an_input() {
    let build = Build::new();
    symlink("../target/gen", build.root.join("src/gen")).unwrap();
    let held = build.holds("", &[], |build| {
        build.write("target/gen/deep/types.ts", "new");
    });
    assert_eq!(refused(&build, held), Path::new("target/gen/deep/types.ts"));
}

/// Whether the scan passes when a tool names `input` below a link to the checkout.
fn holds_through_a_link(
    build: &Build,
    input: &str,
    change: impl FnOnce(&Build),
) -> io::Result<bool> {
    let beside = tempfile::tempdir().unwrap();
    let link = beside.path().canonicalize().unwrap().join("checkout");
    symlink(&build.root, &link).unwrap();
    build.holds("", &[link.join(input).to_str().unwrap()], change)
}

#[test]
fn a_named_input_that_is_missing_still_counts_with_its_folder() {
    let input = "target/gen/deep/missing.d.ts";
    let come_and_go = |build: &Build| {
        build.write(input, "read by the tool");
        fs::remove_file(build.root.join(input)).unwrap();
    };
    let build = Build::new();
    let held = build.holds("", &[input], come_and_go);
    assert_eq!(refused(&build, held), Path::new("target/gen/deep"));
    let build = Build::new();
    let held = holds_through_a_link(&build, input, come_and_go);
    assert_eq!(
        refused(&build, held),
        Path::new("target/gen/deep"),
        "through a link"
    );
    let build = Build::new();
    assert!(!holds_through_a_link(&build, input, a_run_builds).unwrap());
}

#[test]
fn a_link_on_the_way_to_a_named_input_counts() {
    let input = "target/gen/types.ts";
    let put_aside = |build: &Build| {
        let at = |name: &str| build.root.join(name);
        fs::rename(at(input), at("target/gen/aside")).unwrap();
        build.write(input, "read by the tool");
        fs::remove_file(at(input)).unwrap();
        fs::rename(at("target/gen/aside"), at(input)).unwrap();
    };
    for leads_to in ["../../src/lib.rs", "deep/types.ts"] {
        let linked = || {
            let build = Build::new();
            symlink(leads_to, build.root.join(input)).unwrap();
            build
        };
        let build = linked();
        let held = build.holds("", &[input], put_aside);
        assert!(
            refused(&build, held).starts_with("target/gen"),
            "{leads_to}"
        );
        let build = linked();
        let held = holds_through_a_link(&build, input, put_aside);
        assert!(
            refused(&build, held).starts_with("target/gen"),
            "{leads_to}"
        );
        let build = linked();
        assert!(!holds_through_a_link(&build, input, a_run_builds).unwrap());
    }
}

#[test]
fn a_named_folder_is_scanned_also_through_a_link() {
    let change = |build: &Build| build.write("target/gen/deep/types.ts", "new");
    let build = Build::new();
    let held = build.holds("", &["target/gen"], change);
    assert_eq!(refused(&build, held), Path::new("target/gen/deep/types.ts"));
    let build = Build::new();
    symlink("gen", build.root.join("target/types")).unwrap();
    let held = build.holds("", &["target/types"], change);
    assert_eq!(refused(&build, held), Path::new("target/gen/deep/types.ts"));
}

#[test]
fn a_named_input_that_is_no_plain_file_is_told() {
    let build = Build::new();
    let pipe = build.root.join("target/gen/pipe");
    rustix::fs::mknodat(CWD, &pipe, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
    assert!(build.holds("", &["target/gen/pipe"], a_run_builds).unwrap());
    assert!(
        !build.holds("", &[], a_run_builds).unwrap(),
        "nothing names it"
    );

    let _socket = std::os::unix::net::UnixListener::bind(build.root.join("target/gen/s")).unwrap();
    build
        .holds("", &["target/gen/s"], a_run_builds)
        .unwrap_err();
}
