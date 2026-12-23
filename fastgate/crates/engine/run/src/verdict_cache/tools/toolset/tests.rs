use super::super::Answers;
use super::*;
use fastgate_store::Home;
use std::collections::BTreeMap;
use std::ffi::OsString;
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
        let path = self.dir.path().join(folder).join(NAME);
        self.file(path, "a program", mode)
    }

    fn file(&self, path: PathBuf, text: &str, mode: u32) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    /// A mise that lists the folders in the file `folders` and names what the file `says` holds.
    fn mise(&self) -> String {
        let at = self.dir.path().display();
        let text = format!(
            "#!/bin/sh\ntest \"$1\" = bin-paths && exec cat '{at}/folders'\ncat '{at}/says'\n"
        );
        let mise = self.file(self.dir.path().join("mise"), &text, 0o755);
        mise.display().to_string()
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.dir.path().join(name), text).unwrap();
    }

    fn given(&self) -> Result<String, String> {
        given(&which("/opt/bin/mise"), &self.folders).expect("the folders tell")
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
    assert_eq!(installs.given(), no_answer(), "in no folder");
    let two = installs.program("two", 0o755).display().to_string();
    assert_eq!(installs.given(), Ok(two.clone()), "in the second alone");
    fs::create_dir(installs.dir.path().join("one").join(NAME)).unwrap();
    assert_eq!(installs.given(), Ok(two.clone()), "a folder of its name");
    fs::remove_dir(installs.dir.path().join("one").join(NAME)).unwrap();
    installs.program("one", 0o644);
    assert_eq!(installs.given(), Ok(two), "a file nobody may start");
    let one = installs.program("one", 0o755).display().to_string();
    assert_eq!(installs.given(), Ok(one), "in both");
}

#[test]
fn folders_that_cannot_tell_leave_the_question_to_mise() {
    let query = which("/opt/bin/mise");
    let secret = tempfile::tempdir().unwrap();
    let secret = secret.path().join(".env/bin").display().to_string();
    for folders in ["", "bin\n", "/usr/bin/none\nbin\n", &secret] {
        assert_eq!(given(&query, folders), None, "{folders:?}");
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
    assert!(of(&no_answer(), &two).contains("give no program"));
    assert!(!of(&one, &named("a secret line")).contains("secret"));
}

/// A step or another target can empty the list of mise's folders. The look before the next target
/// then asks mise itself, and what the folders gave before that command says nothing any more.
#[test]
fn what_the_folders_gave_before_a_command_judges_no_later_look() {
    let installs = Installs::new();
    let program = installs.program("one", 0o755).display().to_string();
    let other = installs.program("two", 0o755).display().to_string() + "\n";
    installs.write("folders", &installs.folders);
    let path = crate::verdict_cache::test_path::host();
    let env = BTreeMap::from([("PATH".to_owned(), path.clone())]);
    let effective = vec![(OsString::from("PATH"), OsString::from(path))];
    let query = ToolQuery::new(installs.mise(), ["which", NAME], installs.dir.path());
    let home = Home::fixture(installs.dir.path().join("home"));
    let mut answers = Answers::new(home.case_keys().unwrap());
    let ask = |answers: &Answers| answers.ask(&query, &effective, &env);

    assert_eq!(ask(&answers), Ok(program.clone()));
    installs.write("folders", "");
    installs.write("says", &other);
    answers.next_phase();
    assert_eq!(ask(&answers), Ok(other.clone()));

    // After the run each answer counts beside what the folders say then, whoever asked before.
    installs.write("folders", &installs.folders);
    answers.run_ended();
    let why = ask(&answers).unwrap_err();
    assert!(
        why.contains(&program) && why.contains(other.trim()),
        "{why}"
    );
    installs.write("says", &format!("{program}\n"));
    answers.run_ended();
    assert_eq!(ask(&answers), Ok(format!("{program}\n")));
}
