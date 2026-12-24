use super::*;
use std::fs;

fn id(id: &str) -> ProjectId {
    ProjectId::explicit(id).expect("id")
}

fn place<'a>(project: &'a ProjectId, git: &'a str, prefix: &'a str) -> Place<'a> {
    Place {
        project,
        common_git_dir: Path::new(git),
        prefix,
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    home: Home,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp");
    let home = Home::fixture(dir.path().join("home"));
    Fixture { _dir: dir, home }
}

fn age(folder: &Path, by: Duration) {
    let note = fs::File::options().append(true).open(folder.join(NOTE));
    let at = SystemTime::now() - by;
    note.and_then(|file| file.set_modified(at)).expect("aged");
}

#[test]
fn a_place_has_one_folder_and_its_id_does_not_choose_it() {
    let f = fixture();
    let (one, other) = (id("shop"), id("store"));
    let here = place(&one, "/work/shop/.git", "").folder(&f.home);
    assert_eq!(
        here,
        place(&other, "/work/shop/.git", "").folder(&f.home),
        "a config that names the project anew keeps the graph"
    );
    let clone = place(&one, "/work/again/shop/.git", "").folder(&f.home);
    assert_ne!(here, clone, "a second clone with the same ID has its own");
    let part = place(&one, "/work/shop/.git", "apps/web").folder(&f.home);
    assert_ne!(here, part);
    assert_eq!(
        part,
        place(&one, "/work/shop/.git", "apps/web/").folder(&f.home)
    );
    // The two parts of a place can not run into each other.
    let run_together = place(&one, "/work/shop/.gitapps", "/web").folder(&f.home);
    assert_ne!(part, run_together);
}

#[test]
fn a_folder_reads_as_its_project() {
    let shop = id("shop-4f2a9c01d7be");
    let named = |git, prefix| place(&shop, git, prefix).folder_name();
    let own = |name: String| name.rsplit_once('-').expect("a hash").0.to_owned();
    assert_eq!(own(named("/work/My Shop/.git", "")), "my-shop");
    assert_eq!(own(named("/work/shop/.git", "apps/web/")), "web");
    assert_eq!(own(named("/work/shop.git", "")), "shop-git");
    assert_eq!(own(named("/.git", "")), "repo");
}

#[test]
fn nothing_is_there_before_the_first_result() {
    let f = fixture();
    let shop = id("shop");
    let folder = place(&shop, "/work/shop/.git", "").folder(&f.home);
    assert!(!folder.exists() && !f.home.path(Area::RunGraphs).exists());
    assert_eq!(all(&f.home).expect("listed"), []);
    assert!(aside(&f.home).expect("listed").is_empty());
}

#[test]
fn the_note_says_whose_the_folder_is_and_follows_the_newest_run() {
    let f = fixture();
    let (one, other) = (id("shop"), id("store"));
    let git = f.home.root().join("repo/.git");
    fs::create_dir_all(&git).expect("mkdir");
    let git = git.to_str().expect("text");
    let folder = place(&one, git, "apps/web").make(&f.home).expect("made");
    let project = |home: &Home| {
        let all = all(home).expect("listed");
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].folder, folder);
        assert!(!all[0].is_gone());
        all[0].project.clone()
    };
    assert_eq!(project(&f.home), Some(one));
    place(&other, git, "apps/web").make(&f.home).expect("again");
    assert_eq!(project(&f.home), Some(other));
    fs::remove_dir_all(git).expect("removed");
    assert!(all(&f.home).expect("listed")[0].is_gone());
}

#[test]
fn the_last_use_is_noted_once_a_day() {
    let f = fixture();
    let shop = id("shop");
    let shop = place(&shop, "/work/shop/.git", "");
    let folder = shop.make(&f.home).expect("made");
    let used = || all(&f.home).expect("listed")[0].used.expect("a time");
    let hour = Duration::from_secs(60 * 60);
    age(&folder, hour);
    let before = used();
    shop.make(&f.home).expect("again");
    assert_eq!(used(), before, "a run an hour later writes nothing");
    age(&folder, 30 * hour);
    shop.make(&f.home).expect("again");
    assert!(used() > before);
}

/// A disk without room takes no new time of the last use. The graph has room of its own for what
/// speaks against a result.
#[cfg(unix)]
#[test]
fn a_note_that_is_only_old_need_not_be_written() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let (shop, store) = (id("shop"), id("store"));
    let make = |project| place(project, "/work/shop/.git", "").make(&f.home);
    let folder = make(&shop).expect("made");
    age(&folder, 2 * DAY);
    let mode = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode));
    mode(0o500).expect("shut");
    let (same, other) = (make(&shop), make(&store));
    mode(0o700).expect("open");
    assert_eq!(same.expect("the same graph"), folder);
    assert!(other.is_err(), "nobody would know whose the graph is");
}

#[test]
fn a_folder_that_does_not_say_whose_it_is_is_listed_without_a_project() {
    let f = fixture();
    let shop = id("shop");
    let folder = place(&shop, "/work/shop/.git", "")
        .make(&f.home)
        .expect("made");
    fs::write(folder.join(NOTE), "{\"project\": ").expect("cut off");
    fs::create_dir(f.home.path(Area::RunGraphs).join("bare")).expect("mkdir");
    fs::create_dir(f.home.path(Area::RunGraphs).join(".removed-old-0")).expect("mkdir");
    fs::write(f.home.path(Area::RunGraphs).join("file"), "").expect("write");
    let all = all(&f.home).expect("listed");
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|it| it.project.is_none() && !it.is_gone()));
    assert!(all.iter().all(|it| it.used.is_some()));
    assert_eq!(aside(&f.home).expect("listed").len(), 1);
    // The next run says it again.
    place(&shop, "/work/shop/.git", "")
        .make(&f.home)
        .expect("again");
    let named = super::all(&f.home).expect("listed");
    assert_eq!(named.iter().filter(|it| it.project.is_some()).count(), 1);
}
