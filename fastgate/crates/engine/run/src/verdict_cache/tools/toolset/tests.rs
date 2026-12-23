use super::*;
use std::fs;
use std::path::PathBuf;

const NAME: &str = "node";

/// Two folders of programs, which mise lists in this order.
struct Installs {
    dir: tempfile::TempDir,
    folders: String,
}

impl Installs {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut folders = String::new();
        for name in ["one", "two"] {
            let folder = dir.path().join(name);
            fs::create_dir(&folder).unwrap();
            folders.push_str(&format!("{}\n", folder.display()));
        }
        Self { dir, folders }
    }

    fn program(&self, folder: &str, mode: u32) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = self.dir.path().join(folder).join(NAME);
        fs::write(&path, "a program").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    fn foretold(&self) -> Result<String, String> {
        foretold(&which("/opt/bin/mise"), &self.folders).expect("the folders tell")
    }
}

fn which(manager: &str) -> ToolQuery {
    ToolQuery::new(manager, ["which", NAME], Path::new("/work"))
}

fn no_answer() -> Result<String, String> {
    Err(format!("`/opt/bin/mise which {NAME}` {NO_ANSWER}"))
}

#[test]
fn the_first_folder_that_holds_the_program_gives_it() {
    let installs = Installs::new();
    assert_eq!(installs.foretold(), no_answer(), "in no folder");
    let two = installs.program("two", 0o755).display().to_string();
    assert_eq!(installs.foretold(), Ok(two.clone()), "in the second alone");
    fs::create_dir(installs.dir.path().join("one").join(NAME)).unwrap();
    assert_eq!(installs.foretold(), Ok(two.clone()), "a folder of its name");
    fs::remove_dir(installs.dir.path().join("one").join(NAME)).unwrap();
    installs.program("one", 0o644);
    assert_eq!(installs.foretold(), Ok(two), "a file nobody may start");
    let one = installs.program("one", 0o755).display().to_string();
    assert_eq!(installs.foretold(), Ok(one), "in both");
}

#[test]
fn folders_that_cannot_tell_leave_the_question_to_mise() {
    let query = which("/opt/bin/mise");
    let secret = tempfile::tempdir().unwrap();
    let secret = secret.path().join(".env/bin").display().to_string();
    for folders in ["", "bin\n", "/usr/bin/none\nbin\n", &secret] {
        assert_eq!(foretold(&query, folders), None, "{folders:?}");
    }
}

#[test]
fn only_mise_is_asked_for_its_folders() {
    let folders = |query: ToolQuery| folders_of(&query);
    let at = Path::new("/work");
    let bin_paths = ToolQuery::new("/opt/bin/mise", ["bin-paths"], at);
    assert_eq!(folders(which("/opt/bin/mise")), Some(bin_paths));
    for query in [
        which("/opt/bin/rustup"),
        which("/opt/bin/mise.exe"),
        which("mise"),
        ToolQuery::new("/opt/bin/mise", ["where", NAME], at),
    ] {
        assert_eq!(folders(query.clone()), None, "{query:?}");
    }
}

#[test]
fn an_answer_after_the_run_differs_when_it_names_another_program_or_none() {
    let query = which("/opt/bin/mise");
    let of = |before: &Result<String, String>, said: &Result<String, String>| {
        differs(&query, before, said).unwrap_or_default()
    };
    let named = |text: &str| Ok(text.to_owned());
    let (one, two) = (named("/one/node"), named("/two/node\n"));
    assert_eq!(of(&one, &named("/one/node\n")), "");
    assert_eq!(of(&no_answer(), &no_answer()), "");
    // A failed question refuses the pass with its own reason.
    assert_eq!(of(&one, &Err("`mise` could not start".into())), "");
    let why = of(&one, &two);
    assert!(
        why.contains("`/two/node`") && why.contains("`/one/node`"),
        "{why}"
    );
    assert!(of(&one, &no_answer()).contains("names no program"));
    assert!(of(&no_answer(), &two).contains("gave no program"));
    assert!(!of(&one, &named("a secret line")).contains("secret"));
}
