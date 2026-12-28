use super::*;
use std::fs;

#[test]
fn one_question_answers_for_every_program_until_a_command_has_run() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path();
    let program = |path: &str, text: &str| {
        fs::create_dir_all(at.join(path).parent().unwrap()).unwrap();
        fastgate_base::executable::write_for_test(&at.join(path), text, 0o755);
        at.join(path)
    };
    let mise = format!(
        "#!/bin/sh\necho $1 >> '{0}/asked'\n\
         case $1 in bin-paths) echo '{0}/old';; which) echo \"{0}/new/$2\";; esac\n",
        at.display()
    );
    let mise = program("mise", &mise);
    let old = ["bun", "node"].map(|name| program(&format!("old/{name}"), ""));
    let env = BTreeMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]);
    let answers = |managers: &Managers| {
        ["bun", "node", "bun"].map(|name| {
            let answer = managers.choice((&mise, name), at, &env).unwrap();
            Path::new(answer.unwrap().trim()).to_owned()
        })
    };
    let asked = || {
        let asked = fs::read_to_string(at.join("asked")).unwrap();
        fs::remove_file(at.join("asked")).unwrap();
        asked.lines().map(str::to_owned).collect::<Vec<_>>()
    };

    let before = answers(&Managers::default());
    assert_eq!(before, [&*old[0], &old[1], &old[0]]);
    assert_eq!(asked(), ["bin-paths"]);
    let after = answers(&Managers::after_a_command());
    assert_eq!(
        after,
        ["new/bun", "new/node", "new/bun"].map(|path| at.join(path))
    );
    assert_eq!(asked(), ["which", "which"], "mise says it itself");
}
