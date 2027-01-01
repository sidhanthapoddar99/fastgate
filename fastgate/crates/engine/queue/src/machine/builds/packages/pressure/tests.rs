use super::*;
use crate::builds::packages::tests::finish_compiler;
use crate::builds::packages::{self, Cache, Kind, Pool, disk, parent};
use std::fs;

// Use the measured sizes in pages so the same claims work on a small test tmpfs.
const PAGE: u64 = 4096;
const BUDGET: u64 = (12 << 30) / PAGE;
const IDLE: u64 = 5_866_565_632 / PAGE;
const ACTIVE: u64 = 5_983_281_152 / PAGE;

fn idle(cache: &Cache, source: &Path) -> u64 {
    let other = source.join("idle");
    fs::create_dir(&other).unwrap();
    let b = crate::builds::claim(&cache.store, BUDGET, BUDGET / 2, &other, None).unwrap();
    let bucket = parent(&b.dir).unwrap();
    let mut entry = disk::entry(bucket, &cache.boot).unwrap();
    entry.retained = IDLE;
    entry.growth = 0;
    entry.idle = Some(IDLE);
    let mut pool = Pool::default();
    // The last package leaves with the tree, even if the others suffice.
    let groups = [
        527_572_992,
        629_436_416,
        338_751_488,
        137_310_208,
        26_791_936,
    ];
    for (i, bytes) in groups.into_iter().enumerate() {
        let key = PathBuf::from(format!("workspace/p{i}"));
        fs::create_dir_all(b.dir.join(&key)).unwrap();
        pool.claim(
            &key,
            source,
            bytes / PAGE,
            0,
            Kind::Notes(format!("p{i}")),
            "",
        )
        .unwrap();
        let slot = pool.slots.get_mut(&key).unwrap();
        slot.bytes = bytes / PAGE;
        slot.work_us = packages::policy::SAVE_AFTER_US;
    }
    entry.packages = Some(pool);
    disk::save(bucket, &entry).unwrap();
    groups.into_iter().map(|n| n / PAGE).sum()
}

fn start(cache: &Cache) {
    let bucket = parent(&cache.dir).unwrap();
    let mut entry = disk::entry(bucket, &cache.boot).unwrap();
    entry.retained = ACTIVE;
    entry.growth = 0;
    let pool = entry.packages.as_mut().unwrap();
    pool.initial = ACTIVE;
    pool.budget = BUDGET;
    pool.grant = BUDGET / 2;
    pool.demand = Demand::default();
    disk::save(bucket, &entry).unwrap();
}

fn edit(source: &Path, dir: &Path, mut first_refusal: impl FnMut()) -> usize {
    let claim = |key: &str, bytes| packages::reserve(&dir.join(key), source, bytes / PAGE);
    let mut held = Vec::new();
    let mut count = 0;
    let mut first = true;
    // Each pair has one measured output and one measured note generation.
    // The library retires as the downstream compilers start. Its test still runs.
    let lib = [
        claim("lib-out", 30_154_752).unwrap(),
        claim("lib", 321_343_488).unwrap(),
    ];
    held.push(claim("test-out", 31_793_152).unwrap());
    held.push(claim("test", 189_493_248).unwrap());
    lib.into_iter().for_each(finish_compiler);
    for (i, (out, notes)) in [
        (112_996_352, 475_537_408),
        (55_246_848, 389_484_544),
        (100_990_976, 359_124_992),
    ]
    .into_iter()
    .enumerate()
    {
        held.push(claim(&format!("out{i}"), out).unwrap());
        match claim(&format!("notes{i}"), notes) {
            Ok(pin) => {
                held.push(pin);
                count += 1;
            }
            Err(why) => {
                assert_eq!(why.to_string(), "ram.budget is full");
                if first {
                    first_refusal();
                    first = false;
                }
            }
        }
    }
    held.into_iter().for_each(finish_compiler);
    count + 2
}

fn copy(ram: &Path, source: &Path, _: &AtomicU64) -> io::Result<packages::Publish> {
    if ram.ends_with("p0") {
        // Hold the first copy until the rest of the compilers have started.
        let socket = UnixDatagram::bind(source.join("resume"))?;
        socket.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
        socket.send_to(b"1", source.join("started"))?;
        socket.recv(&mut [0])?;
    }
    Ok(Box::new(|| Ok(())))
}

fn hold_save(source: &Path) -> UnixDatagram {
    let started = UnixDatagram::bind(source.join("started")).unwrap();
    started
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    started
}

// Hold off queued pressure notifications while the test inspects the
// first pass and resets demand for the next edit.
fn finish_save(cache: &Cache, source: &Path, started: &UnixDatagram) -> FileLock {
    let serial = fs::File::open(cache.store.root().join("save-ram.lock")).unwrap();
    assert!(serial.try_lock().is_err());
    started.send_to(b"1", source.join("resume")).unwrap();
    FileLock::exclusive(serial).unwrap()
}

#[test]
fn one_pass_takes_the_second_edit_from_two_units_in_ram_to_all_five() {
    let (temp, cache, dir) = super::super::tests::with_stage(copy);
    let source = temp.path();
    let saved = idle(&cache, source);
    let bucket = parent(&cache.dir).unwrap();
    let started = hold_save(source);
    start(&cache);
    let count = edit(source, &dir, || {
        started.recv(&mut [0]).unwrap();
    });
    let _finished = finish_save(&cache, source, &started);
    assert_eq!(count, 2);
    let (usage, active) = packages::usage(bucket, &cache.boot).unwrap();
    assert_eq!(active.retained, ACTIVE);
    assert_eq!(usage.pending, 0);
    assert_eq!(usage.used, ACTIVE + IDLE - saved);
    start(&cache);
    assert_eq!(edit(source, &dir, || panic!("second refusal")), 5);
}

const UNIT: u64 = 8 * PAGE;

/// A shared edit left three of six packages in RAM. The oldest one
/// needs a save. The others can go without a copy.
fn half_full(cache: &Cache, source: &Path) {
    let bucket = parent(&cache.dir).unwrap();
    let mut entry = disk::entry(bucket, &cache.boot).unwrap();
    entry.retained = 3 * UNIT;
    let pool = entry.packages.as_mut().unwrap();
    pool.budget = entry.growth + entry.retained;
    pool.initial = entry.retained;
    for i in 0..6 {
        let key = PathBuf::from(format!("workspace/p{i}"));
        pool.claim(&key, source, UNIT, 0, Kind::Notes(format!("p{i}")), "")
            .unwrap();
        if i < 3 {
            let path = cache.dir.join(&key);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("work"), vec![1; UNIT as usize]).unwrap();
            let slot = pool.slots.get_mut(&key).unwrap();
            slot.bytes = UNIT;
            slot.work_us = if i == 0 {
                packages::policy::SAVE_AFTER_US
            } else {
                1
            };
        }
    }
    disk::save(bucket, &entry).unwrap();
}

#[test]
fn one_tree_with_room_for_half_its_packages_admits_the_second_edit() {
    let (temp, cache, dir) = super::super::tests::with_stage(copy);
    let source = temp.path();
    half_full(&cache, source);
    let started = hold_save(source);
    let edit = || packages::borrow(&dir.join("p5"), source, UNIT, Kind::Notes("p5".into()), "");
    assert_eq!(edit().unwrap_err().to_string(), "ram.budget is full");
    started.recv(&mut [0]).unwrap();
    assert!(dir.join("p0").exists());
    let _finished = finish_save(&cache, source, &started);
    assert!(!dir.join("p0").exists());
    assert!(!dir.join("p1").exists());
    assert!(dir.join("p2").exists());
    let bucket = parent(&cache.dir).unwrap();
    let mut entry = disk::entry(bucket, &cache.boot).unwrap();
    let pool = entry.packages.as_mut().unwrap();
    pool.demand = Demand::default();
    pool.initial = entry.retained;
    disk::save(bucket, &entry).unwrap();
    let _compiler = edit().expect("second edit fits in RAM");
}

#[test]
fn a_new_request_for_a_sibling_protects_the_package_during_a_slow_save() {
    let (temp, cache, dir) = super::super::tests::with_stage(copy);
    let source = temp.path();
    half_full(&cache, source);
    let started = hold_save(source);
    let request = |key: &str, package: &str| {
        packages::borrow(
            &dir.join(key),
            source,
            UNIT,
            Kind::Notes(package.into()),
            "",
        )
    };
    assert!(request("p5", "p5").is_err());
    started.recv(&mut [0]).unwrap();
    assert!(request("p0-test", "p0").is_err());
    let _finished = finish_save(&cache, source, &started);
    assert!(dir.join("p0/work").is_file());
    assert!(!dir.join("p1").exists());
    assert!(!dir.join("p2").exists());
}

#[test]
fn a_repeat_or_a_retired_compiler_never_adds_to_the_live_demand() {
    let mut demand = Demand::default();
    let a = Path::new("a");
    assert_eq!(demand.record(a, 20, 50, false, 100), Some(70));
    assert_eq!(demand.record(a, 20, 50, false, 100), None);
    demand.missed.get_mut(a).unwrap().birth = None;
    assert_eq!(demand.record(Path::new("b"), 20, 60, false, 100), Some(80));
    assert_eq!(demand.record(Path::new("c"), 20, 30, false, 100), Some(100));
}

#[test]
fn saver_priority_is_local_to_its_thread() {
    use rustix::process::getpriority_process;
    let parent = getpriority_process(None).unwrap();
    std::thread::spawn(|| {
        low_priority();
        let nice = getpriority_process(None).unwrap();
        assert!(nice >= 10);
        let tool = Path::new("/usr/bin/ionice");
        if tool.exists() {
            let tid = rustix::thread::gettid().as_raw_pid().to_string();
            let output = fastgate_base::started::asking(|| {
                fastgate_base::launch::output(
                    std::process::Command::new(tool)
                        .env("LC_ALL", "C")
                        .args(["-p", &tid]),
                )
            })
            .unwrap();
            let class = String::from_utf8_lossy(&output.stdout);
            eprintln!("saver nice {nice}, I/O {class}");
            assert_eq!(class.trim(), "idle");
        }
    })
    .join()
    .unwrap();
    assert_eq!(getpriority_process(None).unwrap(), parent);
}
