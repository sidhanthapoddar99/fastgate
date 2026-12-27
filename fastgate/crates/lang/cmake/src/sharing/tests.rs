use super::*;
use std::collections::BTreeMap;

struct Case {
    root: tempfile::TempDir,
    env: BTreeMap<String, String>,
}

impl Case {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("a project");
        fs::write(root.path().join("CMakeLists.txt"), "project(p C)\n").expect("a list");
        Self {
            root,
            env: BTreeMap::new(),
        }
    }

    fn wanted(&self, words: &[&str], preset: Option<&str>, share: bool) -> bool {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        let project = Project {
            source: ".",
            preset,
            build_type: None,
            words: &words,
            promise: None,
            configure_reads: &[],
            data_readers: None,
            share,
        };
        let env = |name: &str| self.env.get(name).cloned();
        wanted(&project, self.root.path(), self.root.path(), &env)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.root.path().join(name), text).expect("a file");
    }
}

#[test]
fn compiles_are_shared_unless_the_target_says_no() {
    assert!(Case::new().wanted(&[], None, true));
    assert!(!Case::new().wanted(&[], None, false));
}

#[test]
fn a_launcher_of_the_projects_own_wins_wherever_it_is_named() {
    let words = ["-DCMAKE_CXX_COMPILER_LAUNCHER:STRING=sccache"];
    assert!(!Case::new().wanted(&words, None, true));

    let mut env = Case::new();
    env.env
        .insert("CMAKE_C_COMPILER_LAUNCHER".into(), String::new());
    assert!(!env.wanted(&[], None, true));

    let launcher = "set(CMAKE_C_COMPILER_LAUNCHER ccache CACHE STRING \"\")\n";
    let toolchain = Case::new();
    toolchain.write("tools.cmake", launcher);
    assert!(!toolchain.wanted(&["--toolchain", "tools.cmake"], None, true));
    assert!(!toolchain.wanted(&["--toolchain", "gone.cmake"], None, true));

    let preset = Case::new();
    let text = r#"{"configurePresets": [{"cacheVariables": {"CMAKE_C_COMPILER_LAUNCHER": "x"}}]}"#;
    preset.write("CMakePresets.json", text);
    assert!(!preset.wanted(&[], Some("ci"), true));

    let lists = Case::new();
    lists.write("CMakeLists.txt", launcher);
    assert!(!lists.wanted(&[], None, true));
}

/// A compiler finds the programs it runs from the folder the build tool starts it in, which the
/// build picks, so a relative entry of `PATH` can lead it to another program than the one its
/// identity names.
#[test]
fn a_relative_search_path_shares_nothing() {
    for search in ["bin:/usr/bin:/bin", "/usr/bin::/bin", "/usr/bin:."] {
        let mut case = Case::new();
        case.env.insert("PATH".into(), search.into());
        assert!(!case.wanted(&[], None, true), "{search}");
    }
    let mut case = Case::new();
    case.env.insert("PATH".into(), "/usr/bin:/bin".into());
    assert!(case.wanted(&[], None, true));
}

#[test]
fn a_compiler_that_is_a_launcher_stays_alone() {
    let mut case = Case::new();
    case.write("ccache", "");
    let program = case.root.path().join("ccache");
    let open = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&program, open).expect("an executable");
    let named = format!("{} gcc", program.display());
    case.env.insert("CC".into(), named);
    assert!(!case.wanted(&[], None, true));
}

#[test]
fn a_home_with_a_space_in_its_path_shares_nothing() {
    let found = |all: &str| Sharing::find(Path::new(all)).is_some();
    assert!(found("/h/cmake"));
    assert!(!found("/my home/cmake"));
}

#[test]
fn the_build_says_how_its_compiles_went() {
    let dir = tempfile::tempdir().expect("a folder");
    let log = dir.path().join("compiles.log");
    let lines = "hit\nhit\nkept\ncompiled: a.h changed while it was compiled\nalone: `-flto` is not taken\n";
    fs::write(&log, lines).expect("a log");
    let line = counted(&log).expect("a line");
    assert!(line.starts_with("compiles: 2 from the store, 1 compiled and kept, 1 compiled and not kept, 1 without the store, 0 failed"), "{line}");
    assert!(line.contains("first compiled: a.h changed"), "{line}");
    fs::write(&log, "").expect("an empty log");
    assert!(counted(&log).is_none());
}

#[test]
fn the_build_says_how_its_links_went_apart_from_its_compiles() {
    let dir = tempfile::tempdir().expect("a folder");
    let log = dir.path().join("compiles.log");
    let lines = "kept\nlink hit\nlink alone: `-Wl,-Map=t.map` is not taken\n";
    fs::write(&log, lines).expect("a log");
    let line = counted(&log).expect("a line");
    assert!(
        line.starts_with("compiles: 0 from the store, 1 compiled and kept,"),
        "{line}"
    );
    let links = "links: 1 from the store, 0 linked and kept, 0 linked and not kept, 1 without the store, 0 failed; first alone: `-Wl,-Map=t.map` is not taken";
    assert!(line.ends_with(links), "{line}");
    fs::write(&log, "link kept\n").expect("a log of links");
    let line = counted(&log).expect("a line");
    assert!(
        line.starts_with("links: 0 from the store, 1 linked"),
        "{line}"
    );
}

#[test]
fn the_linker_a_driver_runs_is_named_by_what_it_says_or_not_at_all() {
    let gcc = "/usr/bin/ld -plugin /x/liblto_plugin.so -plugin-opt=-fresolution=/tmp/cc1.res --version -lc\n\
               GNU ld (GNU Binutils for Ubuntu) 2.47\nCopyright (C) 2026\n";
    let said = linker_said(gcc).expect("GNU ld");
    assert_eq!(said.version, "GNU ld (GNU Binutils for Ubuntu) 2.47");
    assert_eq!(said.names, ["ld", "ld.bfd"]);
    assert_eq!(said.ran.as_deref(), Some("/usr/bin/ld"));
    for (text, names) in [
        (
            "Ubuntu LLD 18.1.3 (compatible with GNU linkers)\n",
            &["ld.lld"][..],
        ),
        ("LLD 19.1.0 (compatible with GNU linkers)\n", &["ld.lld"]),
        (
            "mold 2.30.0 (compatible with GNU ld)\n",
            &["ld.mold", "mold"],
        ),
        ("GNU gold (GNU Binutils 2.42) 1.16\n", &["ld.gold"]),
    ] {
        let said = linker_said(text).expect(text);
        assert_eq!((said.names, said.ran), (names, None), "{text}");
    }
    assert!(linker_said("Frob linker 1.0\n").is_none());
    assert!(linker_said("").is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn a_replaced_executable_still_makes_a_startable_build_link() {
    use std::time::{Duration, Instant};

    const COPY: &str = "FG_CMAKE_REPLACED_COPY";
    let temp = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    if std::env::var_os(COPY).as_deref() == Some(exe.as_os_str()) {
        fs::remove_file(exe).unwrap();
        let root = temp.path();
        let deadline = Instant::now() + Duration::from_secs(30);
        let folder = Folder::take(root, "build", root, deadline, &|| {}).unwrap();
        Sharing::find(root).unwrap().prepare(&folder, root).unwrap();
        assert!(folder.fastgate().is_file());
        return;
    }
    let copy = temp.path().join("local-copy");
    let mut cp = std::process::Command::new("cp");
    assert!(
        fastgate_base::launch::status(cp.arg(exe).arg(&copy))
            .unwrap()
            .success()
    );
    let mut command = std::process::Command::new(&copy);
    command
        .env(COPY, &copy)
        .arg("a_replaced_executable_still_makes_a_startable_build_link");
    let output = fastgate_base::launch::output(&mut command).unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}"
    );
}
