use crate::place::{Places, Temporary};
use fastgate_store::ProjectId;
use std::path::{Path, PathBuf};

/// The system's folder for temporary files here, which holds a test's own folder too, and a place
/// that is none.
struct Machine {
    _dir: tempfile::TempDir,
    temporary: PathBuf,
    work: PathBuf,
}

impl Machine {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let root = fastgate_base::path::canonical(dir.path()).expect("root");
        let (temporary, work) = (root.join("tmp"), root.join("work"));
        for folder in [&temporary, &work] {
            std::fs::create_dir(folder).expect("mkdir");
        }
        Self {
            _dir: dir,
            temporary,
            work,
        }
    }

    fn is_temporary(&self, project: &ProjectId, checkouts: &[PathBuf]) -> bool {
        let these = Temporary::these([self.temporary.clone()].into_iter(), Some(&self.work));
        places(project, checkouts).temporary(&these)
    }
}

fn places(project: &ProjectId, checkouts: &[PathBuf]) -> Places {
    let names: Vec<&str> = checkouts
        .iter()
        .map(|it| it.to_str().expect("text"))
        .collect();
    Places::of(project, names.into_iter())
}

fn repository(at: &Path) -> ProjectId {
    std::fs::create_dir_all(at.join(".git")).expect("mkdir");
    ProjectId::from_git_common_dir(&at.join(".git"))
}

fn named(id: &str) -> ProjectId {
    ProjectId::explicit(id).expect("id")
}

#[test]
fn a_project_is_temporary_when_every_checkout_lies_in_a_temporary_folder() {
    let machine = Machine::new();
    let (in_tmp, at_work) = (machine.temporary.join("a"), machine.work.join("a"));
    let id = repository(&in_tmp);
    assert!(machine.is_temporary(&id, std::slice::from_ref(&in_tmp)));
    assert!(machine.is_temporary(&id, &[in_tmp.clone(), in_tmp.join("worktree")]));
    assert!(!machine.is_temporary(&id, &[in_tmp.clone(), at_work]));
    assert!(machine.is_temporary(&named("explicit"), std::slice::from_ref(&in_tmp)));
    // Its folder may go: the ID still says where the repository was.
    std::fs::remove_dir_all(&in_tmp).expect("rmdir");
    assert!(machine.is_temporary(&id, &[in_tmp]));
}

#[test]
fn a_place_that_is_not_known_makes_a_project_neither_temporary_nor_gone() {
    let machine = Machine::new();
    let gone = machine.temporary.join("gone");
    for unknown in ["", "relative/folder"] {
        let checkouts = [gone.clone(), PathBuf::from(unknown)];
        assert!(!machine.is_temporary(&named("p"), &checkouts), "{unknown}");
        assert!(!places(&named("p"), &checkouts).gone(), "{unknown}");
    }
    assert!(!machine.is_temporary(&named("p"), &[]));
    assert!(!places(&named("p"), &[]).gone());
}

#[cfg(unix)]
#[test]
fn a_link_in_a_temporary_folder_makes_nothing_temporary_that_lies_elsewhere() {
    let machine = Machine::new();
    let shop = machine.work.join("shop");
    std::fs::create_dir(&shop).expect("mkdir");
    let link = machine.temporary.join("shop");
    std::os::unix::fs::symlink(&shop, &link).expect("link");
    let checkouts = [link];
    assert!(!machine.is_temporary(&named("p"), &checkouts));
    std::fs::remove_dir(&shop).expect("rmdir");
    assert!(
        machine.is_temporary(&named("p"), &checkouts),
        "nothing is there"
    );
}

/// A worktree in `/tmp` of a repository at work: the run history knows only the worktree.
#[test]
fn a_temporary_worktree_of_a_repository_elsewhere_is_not_temporary() {
    let machine = Machine::new();
    let at_work = machine.work.join("shop");
    let derived = repository(&at_work);
    let worktree = machine.temporary.join("fix");
    std::fs::create_dir(&worktree).expect("mkdir");
    let checkouts = [worktree.clone()];
    assert!(
        !machine.is_temporary(&derived, &checkouts),
        "its ID says so"
    );
    assert!(!places(&derived, &[machine.temporary.join("gone")]).gone());

    // The ID that a config gives says nothing of the place, but the worktree's file does.
    let of_worktree = at_work.join(".git/worktrees/fix");
    std::fs::create_dir_all(&of_worktree).expect("mkdir");
    let link = |to: &str| std::fs::write(worktree.join(".git"), format!("gitdir: {to}\n"));
    link(of_worktree.to_str().expect("text")).expect("link");
    assert!(!machine.is_temporary(&named("p"), &checkouts));
    link("../../work/shop/.git/worktrees/fix").expect("link");
    assert!(!machine.is_temporary(&named("p"), &checkouts));
    link("../nowhere/.git/worktrees/fix").expect("link");
    assert!(!machine.is_temporary(&named("p"), &checkouts), "unknown");
}

#[test]
fn a_project_is_gone_when_no_folder_of_it_is_there() {
    let machine = Machine::new();
    let main = machine.work.join("shop");
    let id = repository(&main);
    let worktree = main.join(".worktrees/fix");
    assert!(
        !places(&id, std::slice::from_ref(&worktree)).gone(),
        "its repository is there"
    );
    std::fs::remove_dir_all(&main).expect("rmdir");
    assert!(places(&id, &[worktree]).gone());
}

#[test]
fn a_folder_that_holds_the_accounts_home_is_not_temporary() {
    let machine = Machine::new();
    let checkout = [machine.temporary.join("a")];
    let holds = |temporary: &Path, home: &Path| {
        let these = Temporary::these([temporary.to_owned()].into_iter(), Some(home));
        places(&named("p"), &checkout).temporary(&these)
    };
    assert!(holds(&machine.temporary, &machine.work));
    assert!(!holds(Path::new("/"), &machine.work));
    assert!(!holds(&machine.temporary, &machine.temporary.join("me")));
    assert!(!holds(&machine.temporary, &machine.temporary));
    assert!(!holds(Path::new("tmp"), &machine.work), "not a whole path");
}
