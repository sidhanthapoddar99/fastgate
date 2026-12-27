//! What goes of a project by its age, when a person sets fewer days than fastgate does.

use super::{DAY, Machine, run};
use crate::common::{code, looks, stderr, stdout};
use fastgate_base::fs::upkeep;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Makes the file at `path` so many days old.
fn aged(path: &Path, days: u64) {
    let file = fs::File::options().append(true).open(path).expect("open");
    let then = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
    file.set_modified(then).expect("a time");
}

/// One folder of builds of each kind that fastgate makes, for the checkout at `root`, unused for so
/// many days.
fn own_builds(cache: &Path, root: &Path, days: u64) -> Vec<PathBuf> {
    let names = ["lanes/1", "cmake/<24>", "lint/checkout-<32>"];
    let digits = |name: &str| {
        name.replace("<24>", &"a".repeat(24))
            .replace("<32>", &"b".repeat(32))
    };
    let build = |name: &str| {
        let dir = cache.join(digits(name));
        fs::create_dir_all(dir.parent().expect("a kind")).expect("mkdir");
        drop(upkeep::share(&dir, root).expect("a build"));
        fs::write(dir.join("object"), "an object").expect("write");
        aged(&dir.join("lock"), days);
        dir
    };
    names.map(build).to_vec()
}

/// What a person keeps, and what fastgate does not know as its own, all of it unused for a year.
fn of_others(root: &Path, cache: &Path) -> Vec<PathBuf> {
    let in_checkout = ["target", "node_modules", "build", "dist"].map(|name| root.join(name));
    let in_home = ["target", "lanes/other", "cmake/build", "lint/node_modules"];
    let in_home = in_home.map(|name| cache.join(name));
    let all = in_checkout.into_iter().chain(in_home);
    let file = |dir: PathBuf| {
        fs::create_dir_all(&dir).expect("mkdir");
        // It even has a lock, as a build folder of fastgate has.
        for name in ["lock", "file"] {
            fs::write(dir.join(name), "").expect("write");
            aged(&dir.join(name), 365);
        }
        dir.join("file")
    };
    all.map(file).collect()
}

#[test]
fn fewer_days_show_what_goes_and_the_next_answers_take_that_and_nothing_else() {
    let m = Machine::new();
    let ids = (9..=16).map(|day| (day, format!("dddd000000{day:02}")));
    let runs: Vec<_> = ids
        .map(|(day, id)| run("shop", "/code/shop", &id, day * DAY))
        .collect();
    m.sample.keep(&runs);
    let root = m.sample.dir.path();
    let cache = m.claimed("cache", "shop");
    let others = of_others(root, &cache);
    let logs = m.claimed("logs", "shop");
    fs::write(logs.join("old"), "four").expect("write");
    aged(&logs.join("old"), 8);
    let home = m.sample.home.path().join("fastgate");
    let next = |m: &Machine| {
        let doc = m.json(&["projects"]);
        let rows = doc["projects"].as_array().expect("rows").clone();
        let shop = rows
            .into_iter()
            .find(|row| row["project"] == "shop")
            .expect("shop");
        (shop["runs"].clone(), shop["next_cleanup"].clone())
    };
    let nothing = json!({"runs": 0, "logs": 0, "passes": 0, "builds": 0, "graph": 0});
    let answer = || {
        let out = m.ask(&["run", "api.unit"]);
        assert_eq!(code(&out), 0, "{}", stdout(&out));
        stderr(&out)
    };
    answer();
    let builds = own_builds(&cache, root, 8);
    assert_eq!(
        next(&m),
        (json!(9), nothing.clone()),
        "all of it is young enough"
    );
    assert!(stdout(&m.ask(&["projects"])).contains("nothing"));

    let fewer = "reserve:\n  disk-floor: 0KiB\nretention:\n  history-days: 7\n  cache-days: 7\n";
    fs::write(home.join("fastgate.yaml"), fewer).expect("the settings");
    // Today and six days before it stay, one of them the day of a project that is gone.
    let (runs, goes) = next(&m);
    assert_eq!(
        (&runs, &goes["runs"], &goes["logs"]),
        (&json!(9), &json!(5), &json!(4))
    );
    assert!(goes["builds"].as_u64() >= Some(27), "{goes}");
    let list = stdout(&m.ask(&["projects"]));
    assert!(
        list.contains("next clean-up") && list.contains(", 5 runs"),
        "{list}"
    );

    looks::a_day_later(&home);
    let said = answer();
    assert!(
        said.contains("removed 4 B of logs older than 7 days"),
        "{said}"
    );
    assert!(
        said.contains("oldest days of the history, which keeps 7"),
        "{said}"
    );
    assert!(!logs.join("old").exists());
    assert!(
        builds.iter().all(|dir| dir.exists()),
        "a second look on another day is due"
    );
    looks::a_day_later(&home);
    let said = answer();
    assert!(said.contains("3 build folders that nobody needs"), "{said}");
    assert!(!builds.iter().any(|dir| dir.exists()));
    assert_eq!(next(&m), (json!(4), nothing));
    assert!(others.iter().all(|file| file.exists()), "{others:?}");
}

/// A temporary project goes whole, so its young parts go too.
#[test]
fn the_list_says_that_an_old_temporary_project_goes_whole() {
    let m = Machine::new();
    let logs = m.claimed("logs", "trial-old");
    let doc = m.json(&["projects"]);
    let rows = doc["projects"].as_array().expect("rows");
    let row = |name: &str| rows.iter().find(|row| row["project"] == name).expect(name);
    let (old, new) = (row("trial-old"), row("trial-new"));
    assert_eq!(old["next_cleanup"]["runs"], 1);
    assert_eq!(old["next_cleanup"]["logs"], old["bytes"]["logs"]);
    assert!(old["bytes"]["logs"].as_u64() > Some(0) && logs.exists());
    assert_eq!(new["next_cleanup"]["runs"], Value::from(0));
}

#[cfg(target_os = "linux")]
fn advice(days: i64, pressure: bool, lane: bool) -> Value {
    let m = Machine::new();
    let root = m.sample.dir.path();
    let here = root.to_str().unwrap();
    m.sample
        .keep(&[run("here", here, "ffff00000001", days * DAY)]);
    let cache = m.claimed("cache", "here");
    if lane {
        own_builds(&cache, root, 0);
    }
    let floor = if pressure { "100%" } else { "0KiB" };
    let config = format!("reserve:\n  disk-floor: {floor}\nretention:\n  cache-days: 7\n");
    fs::write(m.sample.home.path().join("fastgate/fastgate.yaml"), config).unwrap();
    let doc = m.json(&["status", "--machine", "--disk"]);
    let rows = doc["status"]["analytics"]["builds"]["storage"]["projects"]
        .as_array()
        .unwrap();
    rows.iter().find(|r| r["project"] == "here").unwrap()["command"].clone()
}

#[cfg(target_os = "linux")]
#[test]
fn disk_storage_fine_leaves_even_a_stale_checkout_alone() {
    assert_eq!(advice(10, false, true), Value::Null);
}

#[cfg(target_os = "linux")]
#[test]
fn disk_storage_prefers_pruning_an_idle_lane_under_pressure() {
    assert_eq!(advice(1, true, true), "fastgate cache prune --project here");
}

#[cfg(target_os = "linux")]
#[test]
fn disk_storage_offers_removal_only_after_cache_days_under_pressure() {
    assert_eq!(advice(9, true, false), "fastgate projects remove here");
    assert_eq!(advice(1, true, false), "fastgate projects");
}
