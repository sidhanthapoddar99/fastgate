use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

/// Why a stop that starts `words` is refused. `ROOT` stands for the checkout, `DATA` for the
/// private data of the instance and `AWAY` for a folder elsewhere.
fn refused(words: &[&str]) -> Option<String> {
    let folder = tempfile::tempdir().unwrap();
    let top = fastgate_base::path::canonical(folder.path()).unwrap();
    let [root, data, away] = ["checkout", "data", "away"].map(|name| top.join(name));
    for place in [&root, &data, &away] {
        fs::create_dir(place).unwrap();
        for file in ["stop.sh", "stop.py", "stop=blue.sh", "other.sh", "bound"] {
            let of_checkout = format!("#!{}\n", root.join("other.sh").display());
            let first = match file {
                "bound" => of_checkout.as_str(),
                _ => "#!/bin/sh\n",
            };
            let file = place.join(file);
            fs::write(&file, first).unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let text = |path: &Path| path.to_str().unwrap().to_owned();
    let words = words.iter().map(|word| {
        let word = word.replace("ROOT", &text(&root));
        word.replace("DATA", &text(&data))
            .replace("AWAY", &text(&away))
    });
    let words: Vec<_> = words.collect();
    let env = BTreeMap::from([
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("FASTGATE_DIR".to_owned(), text(&data)),
    ]);
    let untold = |name: &str, why: &str| format!("{name}: {why}");
    let (name, args) = words.split_first().unwrap();
    let names = ["stop.sh", "stop.py"].map(PathBuf::from);
    Step::programs(&root, (name, args), &env, &no_manager, &untold)
        .and_then(|(tool, _)| Step::check_operands(&root, &tool, args, &data, None, &names))
        .err()
}

/// A stop runs in a copy of the project's verified files. So whatever else could change between
/// the start and the stop may not give it a program, a script, a folder or a search path.
#[test]
fn a_stop_starts_only_installed_programs_and_verified_files_of_the_project() {
    let private = "cannot come from private state";
    let outside = "inside the project";
    let verified = "must be verified project files";
    let relative = "use relative project paths";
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
        (&["sh", "other.sh"], Some(verified)),
        (&["sh", "DATA/stop.sh"], Some(verified)),
        (&["python3", "-W", "error", "DATA/stop.py"], Some(verified)),
        (&["python3", "-X", "dev", "DATA/stop.py"], Some(verified)),
        (&["python3", "-B", "DATA/stop.py"], Some(verified)),
        (&["python3", "-O", "DATA/stop.py"], Some(verified)),
        (
            &["sh", "-c", "exec sh \"$FASTGATE_DIR/stop.sh\""],
            Some(fixed),
        ),
        (&["sh", "-c", "exec \"$FASTGATE_DIR/stop.sh\""], Some(fixed)),
        (&["sh", "AWAY/stop.sh"], Some(outside)),
        (&["sh", "AWAY/stop=blue.sh"], Some(outside)),
        (&["sh", "-c", "exec sh AWAY/stop.sh"], Some(relative)),
        (&["sh", "-c", "exec sh ROOT/stop.sh"], Some(relative)),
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
