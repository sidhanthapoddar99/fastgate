//! The folder where the Rust tests of a workspace build, for the workspace's Clippy units: what both
//! need is then compiled once. A unit for another system has a folder of its own.

use crate::inputs::Surroundings;
use crate::toolchain;
use fastgate_base::path::{canonical, lexical};
use fastgate_lint::run::BuildFolder;
use fastgate_workspace::check::{Tool, Unit};
use fastgate_workspace::config::{Run, RunKind, TestProfile};
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Starts the name of a folder that a unit for another system has for itself.
const OWN: &str = "for-";

/// Two steps of the slowest clock that stamps files. A watch of the checkout starts one step back,
/// so that a change in the same step counts, and must not count what is made here.
const STAMPS_AGE: Duration = Duration::from_millis(20);

/// For each Cargo workspace that one of `units` checks, by its folder, where all of its tests in
/// `runs` build. A workspace whose tests build in several folders, in one that Clippy may not use, or
/// from other surroundings than Clippy's, has none. A missing folder is made here, before anything
/// watches the checkout.
pub fn of_tests<'a>(
    root: &Path,
    units: impl Iterator<Item = &'a Unit>,
    runs: impl Iterator<Item = &'a Run>,
) -> BTreeMap<PathBuf, BuildFolder> {
    let clippy = units.filter(|unit| unit.tool == Tool::Clippy);
    let around: BTreeMap<PathBuf, Around> = clippy
        .filter_map(|unit| Some((canonical(unit.cwd(root)).ok()?, unit)))
        .map(|(place, unit)| {
            let around = Around::of(root, &place, unit);
            (place, around)
        })
        .collect();
    if around.is_empty() {
        return BTreeMap::new();
    }
    let mut compilers = Compilers::default();
    let mut found: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    let mut apart = BTreeSet::new();
    let mut ways: BTreeMap<PathBuf, Vec<(&Path, Option<&TestProfile>)>> = BTreeMap::new();
    for run in runs {
        let paths = match crate::builds::disk_paths(root, run) {
            None => continue,
            Some(Ok(paths)) => paths,
            // Tests that build in an unknown place may be any workspace's.
            Some(Err(_)) => return BTreeMap::new(),
        };
        // Cargo's target folder comes first, and the workspace before the working folder at the end.
        let [target, .., workspace, _] = paths.as_slice() else {
            continue;
        };
        let Ok(workspace) = canonical(workspace) else {
            continue;
        };
        match clippy_builds_alike(&around, &workspace, (root, run), &mut compilers) {
            Some(alike) if marked(&workspace) => {
                if !alike {
                    apart.insert(workspace.clone());
                }
            }
            _ => continue,
        }
        let way = (run.cwd.as_deref().unwrap_or(root), profile(run));
        ways.entry(workspace.clone()).or_default().push(way);
        found.entry(workspace).or_default().insert(lexical(target));
    }
    found.retain(|workspace, _| !apart.contains(workspace));
    let Ok(root) = canonical(root) else {
        return BTreeMap::new();
    };
    let mut made = Vec::new();
    let one = |(workspace, folders): (PathBuf, BTreeSet<PathBuf>)| {
        let mut folders = folders.into_iter();
        let (Some(folder), None) = (folders.next(), folders.next()) else {
            return None;
        };
        let path = usable(&root, &folder, &mut made)?;
        // Tests that build in two ways leave no single way to build like them.
        let mut ways = ways.remove(&workspace).unwrap_or_default();
        ways.dedup_by_key(|(_, profile)| *profile);
        let tests = match ways[..] {
            [(cwd, Some(profile))] => Some((cwd.to_owned(), profile.clone())),
            _ => None,
        };
        Some((workspace, BuildFolder { path, tests }))
    };
    let usable = found.into_iter().filter_map(one).collect();
    if !made.is_empty() {
        std::thread::sleep(STAMPS_AGE);
    }
    usable
}

/// What says where a Clippy unit builds: the same for units that wait for each other's builds. It
/// stands for the folder of its workspace's tests in `folders`, else for the workspace, and for the
/// unit's own folder there. `None` for another tool and for a workspace that cannot be found.
pub fn builds_in(
    root: &Path,
    unit: &Unit,
    folders: &BTreeMap<PathBuf, BuildFolder>,
) -> Option<PathBuf> {
    if unit.tool != Tool::Clippy {
        return None;
    }
    let manifest = unit.cwd(root).join("Cargo.toml");
    let workspace = crate::builds::workspace::root_of(root, manifest.to_str()?).ok()?;
    let workspace = canonical(&workspace).ok()?;
    let shared = folders.get(&workspace).map(|folder| folder.path.clone());
    Some(own(&unit.args, shared.unwrap_or(workspace)))
}

/// fastgate's settings of Cargo's test profile for `run`. `None` when the run names a profile of its
/// own.
fn profile(run: &Run) -> Option<&TestProfile> {
    match &run.kind {
        RunKind::Rust(test) if test.build.profile.is_none() => Some(&test.build.settings.profile),
        _ => None,
    }
}

/// Where a unit with `args` builds when its workspace builds in `folder`: there, or in a folder of its
/// own below it when they name the system to check for. Cargo lets one build at a time into a folder,
/// and two systems have only build scripts and macros in common, so each is checked beside the others.
pub(super) fn own(args: &[String], folder: PathBuf) -> PathBuf {
    let systems = args.iter().filter_map(|arg| arg.strip_prefix("--target="));
    let systems = systems.collect::<Vec<_>>().join("+");
    if systems.is_empty() {
        return folder;
    }
    // A system can also be named by the path of its description.
    let special = |c: char| !c.is_ascii_alphanumeric() && !"_-+".contains(c);
    folder.join(format!("{OWN}{}", systems.replace(special, "-")))
}

/// Whether `dir` has the name of a folder that a unit for another system has for itself.
pub(crate) fn is_own(dir: &Path) -> bool {
    let name = dir.file_name().and_then(|name| name.to_str());
    name.is_some_and(|name| name.starts_with(OWN))
}

/// Whether every Clippy unit in `workspace` calls Cargo from the same surroundings as the test build
/// of `run`. `None` when no unit is there. What cannot be read is not the same, and neither is a
/// test build under a `wrap`, which can set anything.
fn clippy_builds_alike(
    units: &BTreeMap<PathBuf, Around>,
    workspace: &Path,
    (root, run): (&Path, &Run),
    compilers: &mut Compilers,
) -> Option<bool> {
    let inside = units
        .iter()
        .filter(|(place, _)| place.starts_with(workspace));
    let mut inside = inside.map(|(_, around)| around).peekable();
    inside.peek()?;
    if !run.wrap.is_empty() {
        return Some(false);
    }
    let Ok(cwd) = canonical(run.cwd.as_deref().unwrap_or(root)) else {
        return Some(false);
    };
    let Ok(tests) = Surroundings::of(&cwd, &run.env) else {
        return Some(false);
    };
    Some(inside.all(|unit| {
        let same = unit.cargo.as_ref().is_some_and(|cargo| cargo.same(&tests));
        same && compilers.same(unit.rustc.as_deref(), &cwd, &run.env)
    }))
}

/// What a Clippy unit's Cargo call gets from outside its own words.
struct Around {
    cargo: Option<Surroundings>,
    /// The compiler of the toolchain Clippy runs from.
    rustc: Option<PathBuf>,
}

impl Around {
    fn of(root: &Path, place: &Path, unit: &Unit) -> Self {
        let launch = toolchain::launch(unit, root);
        Self {
            cargo: Surroundings::of(place, &BTreeMap::new()).ok(),
            rustc: launch.ok().map(|launch| launch.rustc()),
        }
    }
}

/// What each compiler said of itself, asked once: every unit and target of a workspace may share one.
#[derive(Default)]
struct Compilers {
    clippy: BTreeMap<PathBuf, Option<String>>,
    tests: BTreeMap<(PathBuf, BTreeMap<String, String>), Option<String>>,
}

impl Compilers {
    /// Whether Clippy's compiler `rustc` and the one of a test build in `cwd` with the variables
    /// `set` are the same. One folder for two compilers would hold every outside crate twice.
    fn same(&mut self, rustc: Option<&Path>, cwd: &Path, set: &BTreeMap<String, String>) -> bool {
        let Some(rustc) = rustc else {
            return false;
        };
        let clippy = self.clippy.entry(rustc.to_owned());
        let clippy = clippy.or_insert_with(|| toolchain::ask(cwd, rustc.as_ref(), &[]).version());
        let tests = self.tests.entry((cwd.to_owned(), set.clone()));
        let tests = tests.or_insert_with(|| toolchain::compiler(cwd, set));
        clippy.is_some() && clippy == tests
    }
}

/// Whether a Clippy that runs in `place` leaves Cargo's marker in its build folder. A scan of the
/// checkout takes a folder without it for input. Cargo writes none for a call that keeps a compiler
/// wrapper out.
pub(super) fn marked(place: &Path) -> bool {
    let get = |name: &str| std::env::var_os(name);
    get("CARGO_CACHE_RUSTC_INFO").is_none_or(|value| value != "0")
        && !crate::inputs::cargo::names_build(place, get, "rustc-wrapper")
}

/// The real path of `folder`, made when it is missing, if it lies in the checkout `root` and Git
/// ignores all of it: other checkouts never build there, and a scan of the checkout passes it by.
/// Nothing is made for a folder that does not suit. Each folder made on the way is added to `made`.
fn usable(root: &Path, folder: &Path, made: &mut Vec<PathBuf>) -> Option<PathBuf> {
    // The part that is there says where the rest will be, whatever links lead to it.
    let there = folder.ancestors().find(|part| part.exists())?;
    let missing = folder.strip_prefix(there).ok()?;
    let mut real = canonical(there).ok()?;
    let whole = real.join(missing);
    if whole == root || !whole.starts_with(root) || !real.starts_with(root) {
        return None;
    }
    if !missing.as_os_str().is_empty() && !fastgate_workspace::git::would_ignore(&real, missing) {
        return None;
    }
    for name in missing {
        real.push(name);
        match std::fs::create_dir(&real) {
            Ok(()) => made.push(real.clone()),
            Err(why) if why.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
    }
    fastgate_workspace::git::ignored_whole(&real)
        .unwrap_or(false)
        .then_some(real)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load, migrate::write_test_project};
    use std::fs;

    /// The one Clippy unit of [`folders`], which starts in a member of the workspace.
    fn unit() -> Unit {
        Unit {
            name: "lint".into(),
            tool: Tool::Clippy,
            root: "leaf".into(),
            paths: Vec::new(),
            args: Vec::new(),
            version: String::new(),
            launcher: Vec::new(),
            executable: None,
            project_file: None,
            clippy: Default::default(),
            incremental: false,
        }
    }

    /// What [`of_tests`] finds for a workspace whose test targets are `targets`, with the files
    /// `more`: the folder below the checkout. Nothing is made there when it finds none.
    fn folder(targets: &str, more: &[(&str, &str)]) -> Option<PathBuf> {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        let leaf = "[package]\nname = 'leaf'\nversion = '0.1.0'\nedition = '2024'\n";
        let pin = include_str!("../../../../../rust-toolchain.toml");
        let own = [
            (
                "Cargo.toml",
                "[workspace]\nresolver = '3'\nmembers = ['leaf']\n",
            ),
            ("leaf/Cargo.toml", leaf),
            ("leaf/src/lib.rs", ""),
            ("rust-toolchain.toml", pin),
        ];
        for (file, text) in own.iter().chain(more) {
            let file = root.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        fastgate_workspace::git::run_git(&root, &["init", "-q"], &[]).unwrap();
        let config = format!("[boundary.sources]\npaths = ['**']\n{targets}");
        write_test_project(root.join("fastgate.toml"), config).unwrap();
        let loaded = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
        let mut found = of_tests(&root, [unit()].iter(), loaded.config.runs.values());
        let folder = found.remove(&root);
        assert!(found.is_empty(), "{found:?}");
        assert_eq!(folder.is_some(), root.join("target").exists());
        folder.map(|folder| folder.path.strip_prefix(&root).unwrap().to_owned())
    }

    /// All tests of the workspace build in one folder that Git ignores, with the compiler, the
    /// variables and the Cargo configs that Clippy has.
    #[test]
    fn clippy_takes_the_folder_of_the_tests_only_when_it_suits() {
        let target = |name: &str, more: &str| {
            format!("[target.{name}]\nboundary = 'sources'\nrunner = 'rust'\n{more}")
        };
        let plain = target("unit", "");
        let one = target("unit", "target-dir = 'target/one'\n");
        let two = one.clone() + &target("other", "target-dir = 'target/two'\n");
        let set = target("unit", "env = { WATCHED = '1' }\n");
        let under = target("unit", "wrap = ['env', 'WATCHED=1']\n");
        let ignored = (".gitignore", "/target\n");
        let watched = "[env]\nWATCHED = '1'\n";
        // Cargo reads the configs above the folder that it starts in: Clippy's `leaf`, the tests' root.
        let (above, below) = (".cargo/config.toml", "leaf/.cargo/config.toml");
        let wrapper = (above, "[build]\nrustc-wrapper = 'false'\n");
        let mut wrong = Vec::new();
        for (what, targets, more, expected) in [
            ("the usual folder", &plain, vec![ignored], Some("target")),
            ("another folder", &one, vec![ignored], Some("target/one")),
            ("two folders", &two, vec![ignored], None),
            ("a folder that Git lists", &plain, vec![], None),
            (
                "a wrapper of the compiler",
                &plain,
                vec![ignored, wrapper],
                None,
            ),
            ("a variable of the tests alone", &set, vec![ignored], None),
            ("a wrap of the tests", &under, vec![ignored], None),
            (
                "the same variable for both",
                &set,
                vec![ignored, (above, watched)],
                Some("target"),
            ),
            (
                "a config for Clippy alone",
                &plain,
                vec![ignored, (below, watched)],
                None,
            ),
            (
                "a config for both",
                &plain,
                vec![ignored, (above, watched)],
                Some("target"),
            ),
        ] {
            let found = folder(targets, &more);
            if found.as_deref() != expected.map(Path::new) {
                wrong.push(format!("{what}: {found:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("; "));
    }

    #[test]
    fn a_unit_for_another_system_builds_below_the_folder_of_the_others() {
        let folder = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            let own = own(&args, PathBuf::from("target"));
            own.to_str().unwrap().replace('\\', "/")
        };
        assert_eq!(folder(&["--package=core", "--all-features"]), "target");
        let mac = "target/for-aarch64-apple-darwin";
        assert_eq!(folder(&["--target=aarch64-apple-darwin"]), mac);
        let both = ["--target=wasm32-wasip2", "--target=x86_64-pc-windows-msvc"];
        let both = folder(&both);
        assert_eq!(both, "target/for-wasm32-wasip2+x86_64-pc-windows-msvc");
        // The path of a description must not lead out of the folder.
        assert_eq!(
            folder(&["--target=../board.json"]),
            "target/for----board-json"
        );
    }

    #[test]
    fn a_folder_that_does_not_suit_leaves_the_checkout_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let base = canonical(dir.path()).unwrap();
        let (root, outside) = (base.join("checkout"), base.join("outside"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fastgate_workspace::git::run_git(&root, &["init", "-q"], &[]).unwrap();
        fs::write(root.join(".gitignore"), "/target\n/away\n/taken\n").unwrap();
        fs::write(root.join("taken"), "a file").unwrap();
        fastgate_base::fs::link::symlink(&outside, &root.join("away")).unwrap();
        let mut made = Vec::new();
        for refused in ["away/target", "kept/target", "taken/target", ""] {
            assert_eq!(
                usable(&root, &root.join(refused), &mut made),
                None,
                "{refused}"
            );
        }
        assert_eq!(usable(&root, &base.join("elsewhere"), &mut made), None);
        assert!(made.is_empty(), "{made:?}");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        assert!(!root.join("kept").exists());

        let deep = root.join("target/one");
        assert_eq!(usable(&root, &deep, &mut made), Some(deep.clone()));
        assert_eq!(made, [root.join("target"), deep.clone()]);
        assert_eq!(usable(&root, &deep, &mut Vec::new()), Some(deep));
    }
}
