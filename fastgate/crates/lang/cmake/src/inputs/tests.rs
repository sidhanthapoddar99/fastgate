use super::*;
use fastgate_workspace::config::{Suite, SuiteTool};

fn suite(configure: &[&str], build_type: Option<&str>) -> Suite {
    Suite {
        tool: SuiteTool::Cmake {
            source: ".".into(),
            preset: None,
            build_type: build_type.map(str::to_owned),
            configure: configure.iter().map(|word| (*word).to_owned()).collect(),
            configure_reads: Vec::new(),
            configure_looks: Vec::new(),
            share_compiles: true,
            data_readers: None,
        },
        paths: Vec::new(),
        args: Vec::new(),
        executable: None,
        launcher: Vec::new(),
        parallel: true,
    }
}

struct Machine {
    root: tempfile::TempDir,
    env: BTreeMap<String, String>,
    /// What each program answers to `--version`.
    versions: BTreeMap<&'static str, &'static str>,
}

impl Machine {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("a project");
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).expect("a folder");
        for name in ["gcc", "g++", "ninja", "clang"] {
            let path = bin.join(name);
            std::fs::write(&path, "").expect("a program");
            std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o700))
                .expect("an executable");
        }
        let env = [("PATH", bin.to_str().expect("UTF-8")), ("HOME", "/h")];
        let env = env.map(|(name, value)| (name.to_owned(), value.to_owned()));
        Self {
            root,
            env: env.into(),
            versions: [
                ("cmake", "4.4"),
                ("gcc", "15"),
                ("g++", "15"),
                ("ninja", "1"),
            ]
            .into(),
        }
    }

    fn inputs(&self, suite: &Suite) -> Result<PassInputs, String> {
        let ask = |query: &ToolQuery| {
            assert_eq!(query.args, ["--version"]);
            let name = Path::new(&query.program).file_name().expect("a name");
            let version = name.to_str().and_then(|name| self.versions.get(name));
            version
                .map(|said| (*said).to_owned())
                .ok_or_else(|| "no such program".to_owned())
        };
        let project = Project::of(suite).expect("a CMake suite");
        let root = self.root.path();
        of(&project, (root, root), &self.env, &ask, Some(self.builds()))
    }

    /// Where fastgate keeps this project's CMake builds.
    fn builds(&self) -> PathBuf {
        self.root.path().join("home/cmake")
    }
}

#[test]
fn everything_the_build_rests_on_changes_the_facts() {
    let plain = suite(&["-DA=1"], None);
    let mut machine = Machine::new();
    let first = machine.inputs(&plain).expect("the inputs");
    assert_eq!(first.folders, [machine.root.path()]);
    assert_eq!(first.ignored, fastgate_run::language::Ignored::Everything);
    assert_eq!(first, machine.inputs(&plain).expect("the same inputs"));
    let mut seen = vec![first.facts];
    let mut differs = |what: &str, inputs: Result<PassInputs, String>| {
        let facts = inputs.expect(what).facts;
        assert!(!seen.contains(&facts), "{what}: {facts:?}");
        seen.push(facts);
    };
    differs("an argument", machine.inputs(&suite(&["-DA=2"], None)));
    differs(
        "a build type",
        machine.inputs(&suite(&["-DA=1"], Some("Debug"))),
    );
    for (program, what) in [
        ("cmake", "CMake's version"),
        ("gcc", "the C compiler's version"),
        ("g++", "the C++ compiler's version"),
        ("ninja", "Ninja's version"),
    ] {
        machine.versions.insert(program, "new");
        differs(what, machine.inputs(&plain));
    }
    machine.versions.insert("clang", "15");
    for (name, value) in [
        ("CC", "clang"),
        ("CFLAGS", "-O3"),
        ("CXXFLAGS", "-O3"),
        ("LDFLAGS", "-static"),
        ("CMAKE_PREFIX_PATH", "/opt"),
        ("CMAKE_GENERATOR", "Unix Makefiles"),
    ] {
        machine.env.insert(name.into(), value.into());
        differs(name, machine.inputs(&plain));
    }
    machine.env.insert("HOME".into(), "/other".into());
    let last = machine.inputs(&plain).expect("the inputs").facts;
    assert_eq!(Some(&last), seen.last());
}

/// A value that a person sets can hold a credential, so the facts hold none, whatever its name.
#[test]
fn no_value_that_a_person_sets_stands_in_the_facts() {
    const SECRET: &str = "s3cr3t-sentinel";
    let mut machine = Machine::new();
    let flags = format!("-DKEY={SECRET}");
    for name in ["CMAKE_ANYTHING", "LIBRARY_ROOT", "CFLAGS", "LDFLAGS"] {
        machine.env.insert(name.into(), flags.clone());
    }
    let inputs = machine.inputs(&suite(&[&flags], None)).expect("the inputs");
    let shown = format!("{inputs:?}");
    assert!(shown.contains("LIBRARY_ROOT"), "{shown}");
    assert!(!shown.contains(SECRET), "{shown}");
}

/// A pass of one worktree answers in another, so a path of the checkout counts alike in each word.
#[test]
fn a_checkout_path_in_any_word_of_configure_counts_alike_in_every_worktree() {
    let configured = |sub: &str| {
        let machine = Machine::new();
        let path = format!("{}/{sub}", machine.root.path().display());
        let inputs = machine.inputs(&suite(&["-S", &path, "-DA=1"], None));
        let mut facts = inputs.expect("the inputs").facts.into_iter();
        facts.find(|fact| fact.name() == "configure")
    };
    assert_eq!(configured("sub"), configured("sub"));
    assert_ne!(configured("sub"), configured("other"));
}

/// fastgate gives CMake each build folder in its home, so the folder that holds them is named
/// before the first configure call makes any of them.
#[test]
fn the_folder_of_fastgate_s_builds_is_named_before_the_first_build() {
    let machine = Machine::new();
    let inputs = machine.inputs(&suite(&[], None)).expect("the inputs");
    assert_eq!(inputs.build_outputs, [machine.builds()]);
    assert!(!machine.builds().exists());
}

#[test]
fn a_compiler_that_is_not_known_gives_no_inputs() {
    let mut machine = Machine::new();
    let put = |name: &str, text: &str| {
        std::fs::write(machine.root.path().join(name), text).expect("a file");
    };
    put("flags.cmake", "set(CMAKE_C_FLAGS -O1)");
    put("cross.cmake", "set(CMAKE_C_COMPILER arm-gcc)");
    let with = |file: &str| suite(&[&format!("-DCMAKE_TOOLCHAIN_FILE={file}")], None);
    let inputs = machine.inputs(&with("flags.cmake")).expect("the inputs");
    assert_eq!(inputs.files[0], machine.root.path().join("flags.cmake"));
    assert_eq!(
        inputs.files.len(),
        3,
        "and both compilers: {:?}",
        inputs.files
    );
    for file in ["cross.cmake", "gone.cmake"] {
        let why = machine.inputs(&with(file)).expect_err(file);
        assert!(why.contains(file), "{why}");
    }
    machine.versions.remove("gcc");
    assert!(machine.inputs(&suite(&[], None)).is_err());
    machine.env.insert("PATH".into(), "/nonexistent".into());
    let why = machine.inputs(&suite(&[], None)).expect_err("no compiler");
    assert!(why.contains("compiler") || why.contains("no such"), "{why}");
}
