//! A link another checkout makes to a file moves its change time and nothing else.

use super::*;

/// A project and, beside it, a folder its links can lead to and another checkout, with the start
/// of a window that comes after every stamp they carry.
struct Linked {
    _dir: tempfile::TempDir,
    project: PathBuf,
    elsewhere: PathBuf,
    other: PathBuf,
    not_before: (i64, i64),
}

impl Linked {
    /// `project/package/index.d.ts` and what `more` adds.
    fn new(more: impl FnOnce(&Path, &Path)) -> (Self, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (project, elsewhere) = (root.join("project"), root.join("elsewhere"));
        let file = project.join("package/index.d.ts");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let other = root.join("other");
        fs::create_dir(&elsewhere).unwrap();
        fs::create_dir(&other).unwrap();
        fs::write(&file, "one").unwrap();
        more(&project, &elsewhere);
        let mut stamped = vec![root.clone(), elsewhere.clone()];
        let mut todo = vec![project.clone(), elsewhere.clone()];
        while let Some(folder) = todo.pop() {
            for entry in fs::read_dir(&folder).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    todo.push(entry.path());
                }
                stamped.push(entry.path());
            }
            stamped.push(folder);
        }
        let stamped: Vec<_> = stamped.iter().map(PathBuf::as_path).collect();
        let linked = Self {
            not_before: after_the_stamps_of(&stamped),
            _dir: dir,
            project,
            elsewhere,
            other,
        };
        (linked, file)
    }

    /// Repeats `change` until `file` carries a stamp inside the window, because a coarse clock
    /// can still show the time before it.
    fn until_it_shows(&self, file: &Path, mut change: impl FnMut(usize)) {
        for round in 0..5_000 {
            change(round);
            if stamp(&statat(CWD, file, AtFlags::empty()).unwrap()) >= self.not_before {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("the change never showed in the window");
    }

    /// Another checkout's install links `file` into its own folder.
    fn link(&self, file: &Path) {
        self.until_it_shows(file, |round| {
            fs::hard_link(file, self.other.join(format!("copy-{round}"))).unwrap();
        });
    }

    fn window(&self, left_out: LeftOut) -> Window {
        Window {
            checkout: self.project.clone(),
            ..window(self.not_before, left_out)
        }
    }

    fn verify(&self) -> io::Result<bool> {
        let mut roots = Roots::default();
        roots.tree(self.project.clone());
        self.window(LeftOut::default()).verify(&roots, &[], &[])
    }

    #[track_caller]
    fn refused(&self, file: &Path) {
        let error = self.verify().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{error}");
        assert_eq!(failed_at(&error), Some(file));
    }
}

#[test]
fn a_link_another_checkout_makes_to_a_scanned_file_is_no_change() {
    let (linked, file) = Linked::new(|project, _| {
        symlink("package/index.d.ts", project.join("bin")).unwrap();
    });
    linked.link(&file);
    linked.verify().unwrap();
}

#[test]
fn a_linked_file_edited_in_place_is_still_a_change() {
    let (linked, file) = Linked::new(|_, _| ());
    linked.link(&file);
    linked.until_it_shows(&file, |_| fs::write(&file, "two").unwrap());
    let written = fs::metadata(&file).unwrap();
    use std::os::unix::fs::MetadataExt;
    assert!((written.mtime(), written.mtime_nsec()) >= linked.not_before);
    linked.refused(&file);
}

#[test]
fn a_moved_change_time_on_a_file_with_one_name_is_still_a_change() {
    let (linked, file) = Linked::new(|_, _| ());
    linked.until_it_shows(&file, |_| {
        fs::set_permissions(&file, Permissions::from_mode(0o644)).unwrap();
    });
    linked.refused(&file);
}

#[test]
fn a_moved_change_time_on_a_folder_is_still_a_change() {
    let (linked, file) = Linked::new(|_, _| ());
    let folder = file.parent().unwrap();
    linked.until_it_shows(folder, |_| {
        fs::set_permissions(folder, Permissions::from_mode(0o755)).unwrap();
    });
    linked.refused(folder);
}

/// The target of a link can lie in a folder no scan lists, so nothing else would see it replaced.
/// The folder above the project is one of these, though other work changes it all the time.
#[test]
fn an_older_linked_file_put_in_the_place_of_a_links_target_is_still_a_change() {
    for beside_the_project in [false, true] {
        let folder = |project: &Path, elsewhere: &Path| match beside_the_project {
            true => project.parent().unwrap().to_owned(),
            false => elsewhere.to_owned(),
        };
        let (linked, _) = Linked::new(|project, elsewhere| {
            let used = folder(project, elsewhere).join("used");
            fs::write(&used, "one").unwrap();
            fs::write(elsewhere.join("older"), "two").unwrap();
            fs::hard_link(elsewhere.join("older"), elsewhere.join("older-too")).unwrap();
            symlink(used, project.join("outside")).unwrap();
        });
        let folder = folder(&linked.project, &linked.elsewhere);
        let used = folder.join("used");
        linked.until_it_shows(&used, |round| {
            let next = folder.join(format!("next-{round}"));
            fs::hard_link(linked.elsewhere.join("older"), &next).unwrap();
            fs::rename(&next, &used).unwrap();
        });
        linked.refused(&used);
    }
}

/// Puts `next`, whose file another checkout links at that moment, in the place of `current`. The
/// file's own folder does not change.
fn swap_an_outer_folder(linked: &Linked, folder: &Path) -> PathBuf {
    let file = |at: &str| folder.join(at).join("lib/index.js");
    linked.link(&file("next"));
    fs::rename(folder.join("current"), folder.join("retired")).unwrap();
    fs::rename(folder.join("next"), folder.join("current")).unwrap();
    file("current")
}

fn two_packages(folder: &Path) {
    for name in ["current", "next"] {
        fs::create_dir_all(folder.join(name).join("lib")).unwrap();
        fs::write(folder.join(name).join("lib/index.js"), name).unwrap();
    }
}

#[test]
fn an_outer_folder_put_in_the_place_of_a_links_target_is_still_a_change() {
    let (linked, _) = Linked::new(|project, elsewhere| {
        two_packages(elsewhere);
        symlink(elsewhere.join("current/lib/index.js"), project.join("bin")).unwrap();
    });
    let used = swap_an_outer_folder(&linked, &linked.elsewhere);
    linked.refused(&used);
}

/// The scan does not list a folder that is left out, so it cannot see one put in its place.
#[test]
fn a_links_target_in_a_folder_left_out_passes_only_while_every_folder_above_it_holds() {
    let left_out = |linked: &Linked| {
        let mut roots = Roots::default();
        roots.tree(linked.project.clone());
        let left_out = declared(&linked.project, &[(".fastignore", "/store")]);
        linked.window(left_out).verify(&roots, &[], &[])
    };
    let store = |project: &Path, _: &Path| {
        two_packages(&project.join("store"));
        symlink("store/current/lib/index.js", project.join("bin")).unwrap();
    };
    let (linked, _) = Linked::new(store);
    let used = linked.project.join("store/current/lib/index.js");
    linked.link(&used);
    left_out(&linked).unwrap();

    let (linked, _) = Linked::new(store);
    let used = swap_an_outer_folder(&linked, &linked.project.join("store"));
    let error = left_out(&linked).unwrap_err();
    assert_eq!(failed_at(&error), Some(used.as_path()));
}

/// A link outside the trees can lead back into one, so the file it ends at proves nothing about
/// the folders it went through.
#[test]
fn a_swapped_folder_that_holds_a_link_back_into_the_tree_is_still_a_change() {
    let selectors = |project: &Path, folder: &Path| {
        fs::create_dir(project.join("lib")).unwrap();
        for (name, file) in [("current", "a"), ("next", "b")] {
            let file = project.join("lib").join(file);
            fs::write(&file, name).unwrap();
            fs::create_dir_all(folder.join(name)).unwrap();
            symlink(file, folder.join(name).join("selector")).unwrap();
        }
        symlink(folder.join("current/selector"), project.join("bin")).unwrap();
    };
    let swap = |folder: &Path| {
        fs::rename(folder.join("current"), folder.join("retired")).unwrap();
        fs::rename(folder.join("next"), folder.join("current")).unwrap();
    };
    let verify = |linked: &Linked| {
        let mut roots = Roots::default();
        roots.tree(linked.project.clone());
        let left_out = declared(&linked.project, &[(".fastignore", "/store")]);
        linked.window(left_out).verify(&roots, &[], &[])
    };

    let (linked, _) = Linked::new(|project, elsewhere| selectors(project, elsewhere));
    let used = linked.project.join("lib/b");
    linked.link(&used);
    swap(&linked.elsewhere);
    assert_eq!(failed_at(&verify(&linked).unwrap_err()), Some(&*used));

    let store = |project: &Path, _: &Path| selectors(project, &project.join("store"));
    let (linked, _) = Linked::new(store);
    linked.link(&linked.project.join("lib/a"));
    verify(&linked).unwrap();

    let (linked, _) = Linked::new(store);
    let used = linked.project.join("lib/b");
    linked.link(&used);
    swap(&linked.project.join("store"));
    assert_eq!(failed_at(&verify(&linked).unwrap_err()), Some(&*used));
}

/// One install can link a file and swap the folder a link goes through. The folder the link ends
/// at then holds the file that was linked, and the tool may have read the other one.
#[test]
fn a_swapped_route_to_a_folder_of_the_tree_refuses_a_file_linked_at_that_moment() {
    let routes = |project: &Path, folder: &Path, packages: &str, link: &str| {
        for (name, package) in [("current", "a"), ("next", "b")] {
            let package = project.join(packages).join(package);
            fs::create_dir_all(&package).unwrap();
            fs::write(package.join("index.js"), name).unwrap();
            fs::create_dir_all(folder.join(name)).unwrap();
            symlink(package, folder.join(name).join("selector")).unwrap();
        }
        let link = project.join(link);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(folder.join("current/selector"), link).unwrap();
    };
    // The scan goes level by level, so it meets the folder through the link first, and then by
    // its own path first.
    for (packages, link) in [("lib/deep", "link"), ("", "lib/deep/link")] {
        for outside in [true, false] {
            for swapped in [true, false] {
                let store = |project: &Path, elsewhere: &Path| match outside {
                    true => elsewhere.to_owned(),
                    false => project.join("store"),
                };
                let (linked, _) = Linked::new(|project, elsewhere| {
                    routes(project, &store(project, elsewhere), packages, link);
                });
                let used = linked.project.join(packages).join("b/index.js");
                linked.link(&used);
                let store = store(&linked.project, &linked.elsewhere);
                if swapped {
                    fs::rename(store.join("current"), store.join("retired")).unwrap();
                    fs::rename(store.join("next"), store.join("current")).unwrap();
                }
                let mut roots = Roots::default();
                roots.tree(linked.project.clone());
                let left_out = declared(&linked.project, &[(".fastignore", "/store")]);
                let checked = linked.window(left_out).verify(&roots, &[], &[]);
                match swapped {
                    true => assert_eq!(failed_at(&checked.unwrap_err()), Some(&*used)),
                    false => assert!(!checked.unwrap()),
                }
            }
        }
    }
}

/// A virtual environment links its interpreter from outside every tree.
#[test]
fn a_link_that_leaves_the_tree_for_good_does_not_refuse_a_linked_file() {
    let (linked, file) = Linked::new(|project, elsewhere| {
        fs::create_dir(elsewhere.join("bin")).unwrap();
        fs::write(elsewhere.join("bin/python"), "one").unwrap();
        symlink(elsewhere.join("bin/python"), project.join("python")).unwrap();
        symlink(elsewhere.join("bin"), project.join("tools")).unwrap();
        symlink("package", project.join("alias")).unwrap();
        symlink(project, project.join("package/up")).unwrap();
    });
    linked.link(&file);
    linked.verify().unwrap();
}

/// A name that a tool looks up lies in a folder no scan lists, and a folder further up can be
/// swapped with it.
#[test]
fn an_excused_name_under_a_folder_that_changed_is_a_change() {
    let (linked, _) = Linked::new(|_, elsewhere| two_packages(elsewhere));
    let name = linked.elsewhere.join("current/lib/index.js");
    let verify = |linked: &Linked| {
        let mut roots = Roots::default();
        roots.tree(linked.project.clone());
        linked
            .window(LeftOut::default())
            .verify(&roots, std::slice::from_ref(&name), &[])
    };
    verify(&linked).unwrap();
    swap_an_outer_folder(&linked, &linked.elsewhere);
    assert_eq!(failed_at(&verify(&linked).unwrap_err()), Some(&*name));
}
