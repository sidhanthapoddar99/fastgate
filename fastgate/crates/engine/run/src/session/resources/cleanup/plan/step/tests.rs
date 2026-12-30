use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

/// Why a stop that starts `words` is refused. `DATA` stands for the private data of the instance.
fn refused(words: &[&str]) -> Option<String> {
    let folder = tempfile::tempdir().unwrap();
    let top = fastgate_base::path::canonical(folder.path()).unwrap();
    let [root, data] = ["checkout", "data"].map(|name| top.join(name));
    fs::create_dir(&root).unwrap();
    fs::create_dir(&data).unwrap();
    let program = |file: PathBuf, first: &str| {
        fs::write(&file, first).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    };
    program(root.join("stop.sh"), "#!/bin/sh\n");
    program(data.join("stop.sh"), "#!/bin/sh\n");
    program(
        root.join("bound"),
        &format!("#!{}\n", root.join("stop.sh").display()),
    );
    let data = data.to_str().unwrap();
    let words: Vec<_> = words
        .iter()
        .map(|word| word.replace("DATA", data))
        .collect();
    let env = BTreeMap::from([
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("FASTGATE_DIR".to_owned(), data.to_owned()),
    ]);
    let untold = |name: &str, why: &str| format!("{name}: {why}");
    let (name, args) = words.split_first().unwrap();
    Step::programs(&root, (name, args), &env, &no_manager, &untold).err()
}

/// A stop must find the same programs when it replays in a copy of the checkout.
#[test]
fn a_stop_starts_only_installed_programs_and_verified_files_of_the_project() {
    let private = "cannot come from private state";
    let fixed = "keep the project directory and tool search path fixed";
    let mut wrong = Vec::new();
    for (words, why) in [
        (&["sh", "stop.sh"][..], None),
        (&["./stop.sh"], None),
        (&["sh", "-c", "exec sh stop.sh"], None),
        (&["sh", "stop.sh", "--state=DATA", "DATA/handle"], None),
        (&["env", "python3", "-W", "error", "stop.py", "DATA"], None),
        (&["env", "python3", "-X", "dev", "stop.py", "DATA"], None),
        (&["env", "DATA/stop.sh"], Some(private)),
        (&["env", "unresolved-cleanup-tool"], Some("no program")),
        (
            &["sh", "-c", "exec sh \"$FASTGATE_DIR/stop.sh\""],
            Some(fixed),
        ),
        (&["sh", "-c", "exec \"$FASTGATE_DIR/stop.sh\""], Some(fixed)),
        (&["./bound"], Some("as its interpreter")),
        (&["sh", "-c", "cd private && exec sh stop.sh"], Some(fixed)),
        (
            &["sh", "-c", "PATH=\"$FASTGATE_DIR:$PATH\" exec sh stop.sh"],
            Some(fixed),
        ),
        (
            &["sh", "-c", "exec sh -c 'cd private && sh stop.sh'"],
            Some(fixed),
        ),
    ] {
        let told = refused(words);
        let right = match (&told, why) {
            (Some(told), Some(why)) => told.contains(why),
            (told, why) => told.is_none() && why.is_none(),
        };
        if !right {
            wrong.push(format!("{words:?}: {told:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("; "));
}
