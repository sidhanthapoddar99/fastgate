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
            share,
        };
        let env = |name: &str| self.env.get(name).cloned();
        wanted(&project, self.root.path(), &env)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.root.path().join(name), text).expect("a file");
    }
}

#[test]
fn compiles_are_shared_unless_the_target_says_no() {
    let here = CCACHE.here().is_some();
    assert_eq!(Case::new().wanted(&[], None, true), here);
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
fn every_pinned_file_has_a_sum_and_the_version_in_its_name() {
    for file in CCACHE.files {
        assert!(fastgate_base::hex::decode32(file.sha256).is_some());
        let start = format!(
            "https://github.com/ccache/ccache/releases/download/v{0}/ccache-{0}-",
            CCACHE.version
        );
        assert!(file.url.starts_with(&start), "{}", file.url);
    }
}

#[test]
fn a_home_with_a_space_in_its_path_shares_nothing() {
    let home = tempfile::tempdir().expect("a home");
    let program = home.path().join("ccache/4.14.4/ccache");
    fs::create_dir_all(program.parent().expect("a folder")).expect("a folder");
    fs::write(&program, "").expect("a program");
    let open = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&program, open).expect("an executable");
    let found = |all: &str| Sharing::find(home.path(), Path::new(all)).0.is_some();
    assert!(found("/h/cmake"));
    assert!(!found("/my home/cmake"));
}
