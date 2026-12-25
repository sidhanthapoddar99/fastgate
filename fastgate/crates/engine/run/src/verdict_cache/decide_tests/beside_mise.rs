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

/// The checks `names` of the project that `configure` writes, which gets the folder of the stand-ins
/// too, and the folder of its mise.
fn checkout(names: &[&str], configure: impl FnOnce(&Path, &str)) -> (Checkout, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("mise");
    mise(&at);
    let root = dir.path().join("repo");
    fs::create_dir(&root).unwrap();
    let shims = at.join("shims").display().to_string();
    configure(&root, &shims);
    committed_checkout(&root);
    let loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    let checkout = Checkout {
        names: names.iter().map(|name| (*name).to_owned()).collect(),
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

/// The checks of `c` that count what mise does, each alone and beside the others.
fn counting((c, at): (Checkout, std::path::PathBuf)) -> Vec<String> {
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
    let moved = c.names.iter().filter(|name| after[*name] != alone[*name]);
    moved.cloned().collect()
}

/// `plain` starts only `sh`, `itself` starts the program of mise, and `named` lets a shell start it.
#[test]
fn a_key_is_the_same_alone_and_beside_a_check_that_mise_starts() {
    let all = "paths: ['**']\ncustom:\n  \
               itself: { type: test, run: [python3.99, 'true'], reads: [] }\n  \
               named: { type: test, run: [sh, -c, 'python3.99 true'], reads: [] }\n  \
               plain: { type: test, run: [sh, -c, 'true'], reads: [] }\n";
    let names = ["all.itself", "all.named", "all.plain"];
    let found = checkout(&names, |root, _| {
        test_project::write(root, &[("boundaries/all.yaml", all)]);
    });
    assert_eq!(counting(found), ["all.itself", "all.named"]);
}

/// `stepped` has a step that starts the program of mise in an environment of its own.
#[test]
fn a_target_counts_the_mise_of_its_step() {
    let found = checkout(&["plain", "stepped"], |root, shims| {
        let sh = "boundary = 'all'\nrunner = 'command'\ncommand = ['sh', '-c', 'true']\n";
        let config = format!(
            "[boundary.all]\npaths = ['**']\n\
             [step.make]\ncommand = ['{shims}/python3.99', 'true']\nenv = {{ MODE = 'step' }}\n\
             [target.plain]\n{sh}[target.stepped]\n{sh}needs = ['make']\n"
        );
        let file = root.join("fastgate.toml");
        fastgate_workspace::config::migrate::write_test_project(file, config).unwrap();
    });
    assert_eq!(counting(found), ["stepped"]);
}
