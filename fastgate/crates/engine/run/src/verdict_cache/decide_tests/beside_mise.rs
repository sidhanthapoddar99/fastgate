//! What mise does counts for a target when one of its own programs is behind mise's stand-in. The
//! targets of a look share its answers, and what one of them asked says nothing of another.
use super::*;
use std::os::unix::fs::PermissionsExt;

/// A mise that lists the folders in the file `folders`, and in its first one the program
/// `python3.99` of a Python environment, for which it has a stand-in in the folder `shims`.
fn mise(at: &Path) {
    for folder in [
        "bin",
        "shims",
        "env/bin",
        "env/lib/python3.99/site-packages",
    ] {
        fs::create_dir_all(at.join(folder)).unwrap();
    }
    let mise = format!(
        "#!/bin/sh\ncase $1 in bin-paths) exec cat '{}/folders';; config) echo '[]';; *) exit 1;; esac\n",
        at.display()
    );
    fs::write(at.join("env/pyvenv.cfg"), "home = /usr/bin\n").unwrap();
    for (path, text) in [
        ("bin/mise", mise.as_str()),
        ("env/bin/python3.99", "#!/bin/sh\n"),
    ] {
        fs::write(at.join(path), text).unwrap();
        fs::set_permissions(at.join(path), fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::os::unix::fs::symlink(at.join("bin/mise"), at.join("shims/python3.99")).unwrap();
}

/// `plain` starts only `sh`, `itself` starts the program of mise, `named` lets a shell start it, and
/// `stepped` has a step that starts it in an environment of its own.
fn checkout() -> (Checkout, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("mise");
    mise(&at);
    let root = dir.path().join("repo");
    fs::create_dir(&root).unwrap();
    let shims = at.join("shims").display().to_string();
    let sh = "runner = 'command'\ncommand = ['sh', '-c', 'true']\n";
    let config = format!(
        "[boundary.all]\npaths = ['**']\n\
         [step.make]\ncommand = ['{shims}/python3.99', 'true']\nenv = {{ MODE = 'step' }}\n\
         [target.itself]\nboundary = 'all'\nrunner = 'command'\ncommand = ['python3.99', 'true']\n\
         [target.named]\nboundary = 'all'\nrunner = 'command'\ncommand = ['sh', '-c', 'python3.99 true']\n\
         [target.plain]\nboundary = 'all'\n{sh}\
         [target.stepped]\nboundary = 'all'\n{sh}needs = ['make']\n"
    );
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    committed_checkout(&root);
    let loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    let checkout = Checkout {
        names: ["itself", "named", "plain", "stepped"]
            .map(str::to_owned)
            .to_vec(),
        home: Home::fixture(dir.path().join("home")),
        project: ProjectId::from_git_common_dir(&loaded.root.join(".git")),
        // The machine's own mise has no stand-in on this search path.
        env: BTreeMap::from([("PATH".to_owned(), format!("{shims}:/usr/bin:/bin"))]),
        loaded,
        dir,
    };
    (checkout, at)
}

/// The digest of each of `names` in one look, which takes them in this order.
fn looked(c: &Checkout, names: &[&str]) -> BTreeMap<String, String> {
    let languages = Languages::new();
    let nth = fs::read_dir(c.dir.path()).unwrap().count();
    let dir = c.claim(&format!("look-{nth}"));
    let mut run = c.run(&c.home, &dir, &languages);
    run.snapshot_threads = Some(1);
    let names: Vec<_> = names.iter().map(|name| (*name).to_owned()).collect();
    let found = run.decide_all(&c.asked(&names)).snapshots;
    let why = |name: &String| (name.clone(), run.decisions[name].1.why.clone());
    let without = names.iter().filter(|name| !found.contains_key(*name));
    assert_eq!(without.map(why).collect::<Vec<_>>(), [], "without a key");
    found
}

#[test]
fn a_key_is_the_same_alone_and_beside_a_target_that_mise_starts() {
    let (c, at) = checkout();
    let names: Vec<&str> = c.names.iter().map(String::as_str).collect();
    let turned: Vec<&str> = names.iter().rev().copied().collect();
    let write = |folders: &[&str]| {
        let folders = folders.iter().map(|it| at.join(it).display().to_string());
        fs::write(at.join("folders"), folders.collect::<Vec<_>>().join("\n")).unwrap();
    };
    write(&["env/bin", "two"]);
    let alone: BTreeMap<_, _> = names.iter().flat_map(|name| looked(&c, &[name])).collect();
    assert_eq!(looked(&c, &names), alone, "in this order");
    assert_eq!(looked(&c, &turned), alone, "in the other one");
    // Another tool of mise's, which sets its own variables around each program that mise starts.
    write(&["env/bin", "three"]);
    let after = looked(&c, &names);
    let moved: Vec<_> = (names.iter().copied())
        .filter(|name| after[*name] != alone[*name])
        .collect();
    assert_eq!(moved, ["itself", "named", "stepped"]);
}
