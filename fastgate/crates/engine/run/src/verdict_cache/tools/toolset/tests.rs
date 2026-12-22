use super::*;
use std::fs;

/// Two folders of programs, where mise lists the first before the second.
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

    fn program(&self, folder: &str, text: &str) -> String {
        let path = self.dir.path().join(folder).join("node");
        fs::write(&path, text).unwrap();
        format!("{}\n", path.display())
    }

    fn ask(&self, folders: &str) -> Question {
        Question::new("key".into(), folders.into(), "node").unwrap()
    }
}

/// What changed, and how, which gives the folders that mise lists after it.
type Change = (&'static str, fn(&Installs) -> String);

fn no_answer() -> Result<String, String> {
    Err(format!("`mise which node` {NO_ANSWER}"))
}

#[test]
fn an_answer_holds_while_the_folders_and_the_program_are_as_they_were() {
    let installs = Installs::new();
    let answer = Ok(installs.program("two", "a"));
    let mut known = Known::default();
    let asked = installs.ask(&installs.folders);
    assert!(asked.agrees(&answer));
    known.keep(asked, answer.clone());
    assert_eq!(
        known.answer(&installs.ask(&installs.folders)),
        Some(answer.clone())
    );

    let handed: Known = serde_json::from_slice(&serde_json::to_vec(&known).unwrap()).unwrap();
    let asked = installs.ask(&installs.folders);
    assert_eq!(handed.answer(&asked), Some(answer), "a worker takes it");

    let mut other = installs.ask(&installs.folders);
    other.key = "another place or environment".into();
    assert_eq!(known.answer(&other), None);
}

#[test]
fn a_change_of_what_an_answer_rests_on_asks_mise_again() {
    let changes: [Change; 5] = [
        ("another list", |on| {
            on.folders.lines().rev().collect::<Vec<_>>().join("\n")
        }),
        ("an install more", |on| {
            format!("{}{}/three\n", on.folders, on.dir.path().display())
        }),
        ("the program replaced", |on| {
            fs::remove_file(on.dir.path().join("two/node")).unwrap();
            on.program("two", "bb");
            on.folders.clone()
        }),
        ("the program gone", |on| {
            fs::remove_file(on.dir.path().join("two/node")).unwrap();
            on.folders.clone()
        }),
        ("the name in an earlier folder", |on| {
            on.program("one", "b");
            on.folders.clone()
        }),
    ];
    for (what, change) in changes {
        let installs = Installs::new();
        let mut known = Known::default();
        let answer = Ok(installs.program("two", "a"));
        known.keep(installs.ask(&installs.folders), answer);
        let folders = change(&installs);
        assert_eq!(known.answer(&installs.ask(&folders)), None, "{what}");
    }
}

#[test]
fn no_answer_holds_until_a_folder_gets_the_program() {
    let installs = Installs::new();
    let mut known = Known::default();
    let asked = installs.ask(&installs.folders);
    assert!(asked.agrees(&no_answer()));
    known.keep(asked, no_answer());
    let again = known.answer(&installs.ask(&installs.folders));
    assert_eq!(again, Some(no_answer()));
    installs.program("one", "a");
    assert_eq!(known.answer(&installs.ask(&installs.folders)), None);
}

/// A program that only bears the name of mise can answer in its own way, so nothing of it is kept.
#[test]
fn an_answer_that_the_folders_do_not_give_is_never_kept() {
    let installs = Installs::new();
    let second = installs.program("two", "a");
    let elsewhere = Ok(format!("{}/node\n", installs.dir.path().display()));
    let asked = installs.ask(&installs.folders);
    assert!(!asked.agrees(&elsewhere), "a program outside the folders");
    assert!(
        !asked.agrees(&no_answer()),
        "no answer though a folder has it"
    );
    assert!(!asked.agrees(&Err("`mise which node` could not start".into())));
    installs.program("one", "a");
    let asked = installs.ask(&installs.folders);
    assert!(
        !asked.agrees(&Ok(second)),
        "not the first folder that has it"
    );
    assert!(!installs.ask("").agrees(&no_answer()), "no folders listed");
    assert!(Question::new("key".into(), "bin\n".into(), "node").is_none());
}

#[test]
fn only_mise_is_asked_for_its_folders() {
    let at = Path::new("/project");
    let asked = ToolQuery::new("/opt/bin/mise", ["which", "node"], at);
    let folders = folders_of(&asked).unwrap();
    assert_eq!(
        (folders.args, folders.cwd),
        (vec!["bin-paths".into()], at.into())
    );
    for (program, args) in [
        ("/opt/bin/rbenv", ["which", "node"]),
        ("/opt/bin/mise", ["where", "node"]),
        ("mise", ["which", "node"]),
    ] {
        assert!(folders_of(&ToolQuery::new(program, args, at)).is_none());
    }
}
