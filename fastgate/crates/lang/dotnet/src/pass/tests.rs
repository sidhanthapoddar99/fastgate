use super::{float, inputs, inputs_on};
use crate::AFTER_SDK;
use fastgate_run::language::{Fact, PassInputs};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// A checkout in a folder of its own, with an SDK and a home beside it.
struct Machine(tempfile::TempDir);

impl Machine {
    fn new() -> Self {
        let machine = Self(tempfile::tempdir().expect("temp"));
        machine.write("sdk/dotnet", "");
        for folder in [
            "sdk/sdk/8.0.1",
            "sdk/shared/App/8.0.1",
            "sdk/host/fxr/8.0.1",
            "home",
        ] {
            fs::create_dir_all(machine.path(folder)).unwrap();
        }
        machine.write("work/repo/A/A.csproj", "<Project/>");
        let mode = fs::Permissions::from_mode(0o755);
        fs::set_permissions(machine.path("sdk/dotnet"), mode).unwrap();
        machine
    }

    fn path(&self, at: &str) -> PathBuf {
        fastgate_base::path::canonical(self.0.path())
            .unwrap()
            .join(at)
    }

    fn write(&self, at: &str, text: &str) {
        let file = self.path(at);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn inputs(&self) -> Result<PassInputs, String> {
        let root = self.path("work/repo");
        inputs(&root, &root, &self.env(&[], false))
    }

    /// The inputs with the variables `more` too, read the way Windows reads them when `windows` is
    /// set: each name folded to upper case, and looked up without regard to case.
    fn inputs_with(&self, more: &[(&str, PathBuf)], windows: bool) -> Result<PassInputs, String> {
        let root = self.path("work/repo");
        inputs_on(&root, &root, &self.env(more, windows), windows)
    }

    fn env(&self, more: &[(&str, PathBuf)], windows: bool) -> BTreeMap<String, String> {
        let usual = [("PATH", self.path("sdk")), ("HOME", self.path("home"))];
        let all = usual.into_iter().chain(more.iter().cloned());
        let fold = |name: &str| fastgate_base::env::fold_name_on(name.to_owned(), windows);
        all.map(|(name, at)| (fold(name), at.display().to_string()))
            .collect()
    }

    /// Whether `change` gives other inputs.
    fn sees(&self, change: impl FnOnce()) -> bool {
        let before = self.inputs().unwrap();
        assert_eq!(
            before,
            self.inputs().unwrap(),
            "the same machine, asked twice"
        );
        change();
        before != self.inputs().unwrap()
    }
}

#[test]
fn another_sdk_or_runtime_gives_another_pass() {
    let machine = Machine::new();
    let add = |folder: &str| fs::create_dir_all(machine.path(folder)).unwrap();
    assert!(machine.sees(|| add("sdk/sdk/10.0.1")));
    assert!(machine.sees(|| add("sdk/shared/App/9.0.0")));
    assert!(machine.sees(|| add("sdk/host/fxr/9.0.0")));
    assert!(!machine.sees(|| add("sdk/templates/9.0.0")));
}

#[test]
fn settings_above_the_checkout_count_when_they_appear() {
    let machine = Machine::new();
    for file in [
        "global.json",
        "Directory.Build.props",
        "Directory.Packages.props",
    ] {
        assert!(
            machine.sees(|| machine.write(&format!("work/{file}"), "{}")),
            "{file}"
        );
        let files = machine.inputs().unwrap().files;
        assert!(files.contains(&machine.path("work").join(file)));
    }
    assert!(!machine.sees(|| machine.write("work/notes.txt", "x")));
}

#[test]
fn nuget_settings_are_never_opened() {
    let machine = Machine::new();
    for file in ["home/.nuget/NuGet/NuGet.Config", "work/nuget.config"] {
        assert!(machine.sees(|| machine.write(file, "secret")), "{file}");
        // Nobody can read it now, and it still counts.
        let mode = fs::Permissions::from_mode(0o000);
        fs::set_permissions(machine.path(file), mode).unwrap();
        let held = machine.inputs().unwrap();
        assert!(!held.files.contains(&machine.path(file)));
        assert!(
            held.facts
                .iter()
                .any(|fact| Path::new(fact.name()) == machine.path(file))
        );
        fs::remove_file(machine.path(file)).unwrap();
    }
}

#[test]
fn a_floating_version_needs_a_lock_file() {
    let machine = Machine::new();
    let floats = r#"<Project><PackageReference Include="X" Version="1.2.*" /></Project>"#;
    machine.write("work/repo/A/A.csproj", floats);
    let why = machine.inputs().unwrap_err();
    assert!(
        why.contains("`1.2.*`") && why.contains("packages.lock.json"),
        "{why}"
    );
    machine.write("work/repo/A/packages.lock.json", "{}");
    assert!(machine.inputs().is_ok());
    machine.write("work/repo/B/B.csproj", "<Project/>");
    assert!(machine.inputs().unwrap_err().contains("B.csproj"));
    machine.write("work/repo/A/A.csproj", "<Project/>");
    assert!(machine.inputs().is_ok());
    machine.write("work/Directory.Packages.props", floats);
    assert!(
        machine
            .inputs()
            .unwrap_err()
            .contains("Directory.Packages.props")
    );
}

#[test]
fn a_program_that_only_starts_another_one_leaves_the_sdk_unknown() {
    let machine = Machine::new();
    fs::remove_dir_all(machine.path("sdk/sdk")).unwrap();
    assert!(machine.inputs().unwrap_err().contains("no SDK folder"));
}

#[test]
fn only_a_version_with_a_star_floats() {
    for text in [
        r#"Version="1.*""#,
        "<XunitVersion> 2.4.* </XunitVersion>",
        "Version='[1.0, 2.*)'",
        r#"Version="1.0.0-beta.*""#,
        r#"Version="*""#,
        r#"Version="*-*""#,
    ] {
        assert!(float(text).is_some(), "{text}");
    }
    for text in [
        r#"Version="1.2.3""#,
        r#"Include="**/*.cs""#,
        r#"Include="*.*""#,
        r#"Include="**""#,
        r#"Include="a/*""#,
        "<!-- 2 * 3 = 6, so -->",
    ] {
        assert_eq!(float(text), None, "{text}");
    }
}

/// Windows keeps the names of the keyed environment in upper case and still finds each one by its
/// own spelling: the files the SDK reads after each project, and the machine's NuGet settings.
#[test]
fn a_mixed_case_name_counts_in_a_map_folded_as_windows_folds_it() {
    let machine = Machine::new();
    machine.write("after/end.targets", "<Project/>");
    fs::create_dir_all(machine.path("x86/NuGet/Config")).unwrap();
    let more = [
        (AFTER_SDK, machine.path("after/end.targets")),
        ("ProgramFiles(x86)", machine.path("x86")),
    ];
    let held = machine.inputs_with(&more, true).unwrap();
    assert!(
        held.files.contains(&machine.path("after/end.targets")),
        "{held:?}"
    );
    let config = machine.path("x86/NuGet/Config");
    let named = |fact: &Fact| Path::new(fact.name()) == config;
    assert!(held.facts.iter().any(named), "{held:?}");
}

/// MSBuild reads a property, an item list or an escape such as `%3B` in a file's name itself, so
/// the file it opens is not the one named, and no key can hold it.
#[test]
fn a_file_named_with_msbuild_syntax_keeps_no_pass() {
    let machine = Machine::new();
    for name in [
        "$(SubDir)/end.targets",
        "@(Ends).targets",
        "end%3Bmore.targets",
        "%2A.targets",
    ] {
        let more = [(AFTER_SDK, machine.path("after").join(name))];
        let why = machine.inputs_with(&more, false).unwrap_err();
        assert!(why.contains(AFTER_SDK), "{name}: {why}");
    }
}

/// A file the SDK reads after each project can ask for a floating version too, whatever its name.
#[test]
fn a_floating_version_read_after_the_sdk_needs_a_lock_file() {
    let machine = Machine::new();
    let floats = r#"<Project><PackageReference Include="X" Version="1.2.*" /></Project>"#;
    for name in ["after/end.targets", "after/end.xml"] {
        machine.write(name, floats);
        let more = [(AFTER_SDK, machine.path(name))];
        let why = machine.inputs_with(&more, false).unwrap_err();
        assert!(
            why.contains(name) && why.contains("packages.lock.json"),
            "{why}"
        );
    }
}
