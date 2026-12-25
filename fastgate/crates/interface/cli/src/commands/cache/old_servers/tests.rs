use super::*;
use fastgate_queue::{Probe, Queue};
use fastgate_schedule::{Limits, Machine, Request, Wait};
use std::cell::RefCell;

const ONE: &str = "0123456789ab";
const TWO: &str = "ba9876543210";

/// Docker with containers: for each the mark of its home, and the fields that `docker ps` prints.
#[derive(Default)]
struct Docker {
    containers: RefCell<Vec<(String, [&'static str; 4])>>,
    /// The containers that it does not remove.
    stuck: Vec<&'static str>,
}

impl Docker {
    fn answer(&self, words: &[&str]) -> Result<String, String> {
        match words {
            ["ps", rest @ ..] => {
                let mark = (rest.iter())
                    .find_map(|word| word.strip_prefix("label=fastgate.db.home="))
                    .expect("the mark of a home");
                let containers = self.containers.borrow();
                let of_home = containers.iter().filter(|(home, _)| home == mark);
                Ok(of_home.map(|(_, it)| it.join("\t") + "\n").collect())
            }
            ["rm", "--force", "--volumes", id] if self.stuck.contains(id) => {
                Err(format!("cannot remove {id}"))
            }
            ["rm", "--force", "--volumes", id] => {
                self.containers.borrow_mut().retain(|(_, it)| it[0] != *id);
                Ok(format!("{id}\n"))
            }
            _ => panic!("not asked for: {words:?}"),
        }
    }

    fn ids(&self) -> Vec<&'static str> {
        self.containers
            .borrow()
            .iter()
            .map(|(_, it)| it[0])
            .collect()
    }
}

/// A home's folder of the old servers, and the marks that the queue heard of.
struct Fixture {
    _dir: tempfile::TempDir,
    folder: PathBuf,
    docker: Docker,
    given_back: RefCell<Vec<String>>,
}

impl Fixture {
    fn new(servers: &[&str]) -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let folder = dir.path().join("home/db");
        fs::create_dir_all(folder.join("images")).expect("the folder of the servers");
        for server in servers {
            fs::create_dir(folder.join(server)).expect("a server's folder");
            fs::write(folder.join(server).join("server.json"), "{}").expect("its record");
        }
        Self {
            _dir: dir,
            folder,
            docker: Docker::default(),
            given_back: RefCell::default(),
        }
    }

    fn with<R>(&self, look: impl FnOnce(&Left<'_>) -> R) -> R {
        let docker = |words: &[&str]| self.docker.answer(words);
        look(&Left {
            folder: self.folder.clone(),
            docker: &docker,
        })
    }

    fn mark(&self) -> String {
        self.with(|left| left.mark())
    }

    fn started(&self, home: &str, fields: [&'static str; 4]) {
        let mut containers = self.docker.containers.borrow_mut();
        containers.push((home.to_owned(), fields));
    }

    fn clean(&self, until: Instant) -> Gone {
        let heard = |mark: &str| {
            self.given_back.borrow_mut().push(mark.to_owned());
            Ok(())
        };
        self.with(|left| left.clean(&heard, until))
    }
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

/// The older versions wrote it, so it can never change.
#[test]
fn a_home_has_the_mark_that_its_containers_carry() {
    let left = Left {
        folder: "/home/person/.fastgate/db".into(),
        docker: &|_| panic!("nobody asks Docker"),
    };
    assert_eq!(left.mark(), "9b212b8f");
}

#[test]
fn only_this_homes_servers_go_and_their_folder_after_them() {
    let home = Fixture::new(&[ONE, TWO]);
    let mark = home.mark();
    home.started(&mark, ["a", "fastgate-pg-one", ONE, "running"]);
    home.started(&mark, ["b", "fastgate-pg-two", TWO, "exited"]);
    home.started(&mark, ["c", "fastgate-pg-stray", "aaaaaaaaaaaa", "created"]);
    home.started(&mark, ["d", "somebody-else", ONE, "running"]);
    home.started(&mark, ["e", "fastgate-pg-other", "no-server", "running"]);
    home.started("otherone", ["f", "fastgate-pg-far", ONE, "running"]);
    let gone = home.clean(soon());
    assert_eq!(home.docker.ids(), ["d", "e", "f"]);
    assert!(!home.folder.exists() && gone.is_over());
    assert_eq!(*home.given_back.borrow(), [mark]);
    let line = "removed 3 containers of test databases that an older fastgate started";
    assert_eq!(gone.lines(&home.folder), [line]);
}

#[test]
fn a_home_that_never_started_a_server_asks_nobody() {
    let home = Fixture::new(&[]);
    let left = Left {
        folder: home.folder.clone(),
        docker: &|_| panic!("nobody asks Docker"),
    };
    let gone = left.clean(&|_| panic!("the queue counts nothing"), soon());
    assert!(!home.folder.exists() && gone.is_over());
    assert!(gone.lines(&home.folder).is_empty());
}

/// A run of an older fastgate shares the lock of its server for as long as its tests use it.
#[test]
fn a_server_that_a_run_uses_stays_until_the_run_ends() {
    let home = Fixture::new(&[ONE, TWO]);
    let mark = home.mark();
    home.started(&mark, ["a", "fastgate-pg-one", ONE, "running"]);
    home.started(&mark, ["b", "fastgate-pg-two", TWO, "running"]);
    let lock = open_lock_file(&home.folder.join(ONE).join("lock")).expect("its lock");
    lock.lock_shared().expect("a run of an older fastgate");
    let gone = home.clean(soon());
    assert_eq!((gone.containers, gone.is_over()), (1, true));
    assert_eq!(home.docker.ids(), ["a"]);
    assert!(home.folder.join(ONE).join("server.json").exists());
    assert!(home.given_back.borrow().is_empty());
    lock.unlock().expect("the run ends");
    assert_eq!(home.clean(soon()).containers, 1);
    assert!(!home.folder.exists());
}

/// The folder is the only sign that something may still run, so it stays with what did not go.
#[test]
fn a_container_that_stays_keeps_the_folder_and_is_told() {
    let mut home = Fixture::new(&[ONE, TWO]);
    home.docker.stuck = vec!["a"];
    let mark = home.mark();
    home.started(&mark, ["a", "fastgate-pg-one", ONE, "running"]);
    home.started(&mark, ["b", "fastgate-pg-two", TWO, "running"]);
    let gone = home.clean(soon());
    assert_eq!(home.docker.ids(), ["a"]);
    assert!(home.folder.exists() && home.given_back.borrow().is_empty());
    assert!(gone.is_over(), "another day tries again");
    let lines = gone.lines(&home.folder);
    assert!(lines[0].starts_with("removed 1 container of"), "{lines:?}");
    assert!(lines[1].contains("cannot remove a"), "{lines:?}");
}

#[test]
fn without_an_answer_of_docker_everything_stays() {
    let home = Fixture::new(&[ONE]);
    let left = Left {
        folder: home.folder.clone(),
        docker: &|_| Err("`docker` could not be started".into()),
    };
    let gone = left.clean(&|_| panic!("a container may still run"), soon());
    assert!(home.folder.join(ONE).exists() && gone.is_over());
    let lines = gone.lines(&home.folder);
    let folder = home.folder.display().to_string();
    assert!(lines[0].contains("could not be started") && lines[0].contains(&folder));
    assert_eq!(lines.len(), 1);
}

/// Docker takes a container away by itself once its server ends, and then refuses to remove it.
#[test]
fn a_container_that_goes_by_itself_is_no_failure() {
    let home = Fixture::new(&[ONE]);
    home.started(&home.mark(), ["a", "fastgate-pg-one", ONE, "removing"]);
    assert!(home.clean(soon()).lines(&home.folder).is_empty());
    assert!(!home.folder.exists());
}

#[test]
fn what_the_time_does_not_reach_is_for_the_next_answer() {
    let home = Fixture::new(&[ONE]);
    home.started(&home.mark(), ["a", "fastgate-pg-one", ONE, "running"]);
    let gone = home.clean(Instant::now());
    assert!(!gone.is_over() && gone.lines(&home.folder).is_empty());
    assert_eq!(home.docker.ids(), ["a"]);
    assert!(home.folder.exists());
}

/// Otherwise the machine has less memory to give for ever: no other command knows these handles.
#[test]
fn the_queue_gets_back_the_memory_of_this_homes_containers() {
    const CASE: &str = "commands::cache::old_servers::tests::\
        the_queue_gets_back_the_memory_of_this_homes_containers";
    const GIB: u64 = 1 << 30;
    let dir = tempfile::tempdir().expect("a folder");
    if !Store::uses_private_fixture() {
        let status = Command::new(std::env::current_exe().expect("this test"))
            .args(["--exact", CASE, "--nocapture"])
            .env(fastgate_base::env::PRIVATE_QUEUE_ENV, dir.path())
            .status();
        assert!(status.expect("the test in a queue of its own").success());
        return;
    }
    let store = Store::at(&dir.path().join("queue")).expect("a queue");
    let mut queue = Queue::new(store, Limits::test_defaults());
    queue.probe = Probe::Fixed(Machine::fixed(8, 32 * GIB, 32 * GIB));
    queue.cgroups.clear();
    assert!(queue.enclosing_for_run(false).expect("no run").is_none());
    let run = Request::fixture("run", 2, 4 * GIB);
    let mut lease = queue.admit(run, Wait::No, &mut |_| {}).expect("a share");
    lease.reserve_external_memory(GIB).expect("its containers");
    let handle = |mark: &str| format!("postgres/{mark}/engine/{ONE}/container");
    for mark in ["9b212b8f", "otherone"] {
        let kept = lease.change_service("postgres/", usize::MAX, None, Some(&handle(mark)));
        kept.expect("a handle");
    }
    lease.release().expect("the run ends");
    let left = || {
        let all = queue.store.abandoned_services_matching("postgres/");
        let all = all.expect("the handles").into_iter();
        all.flat_map(|(_, handles)| handles).collect::<Vec<_>>()
    };
    assert_eq!(left().len(), 2);
    release(&queue.store, "9b212b8f").expect("given back");
    assert_eq!(left(), [handle("otherone")]);
    release(&queue.store, "otherone").expect("given back");
    assert!(queue.store.scan().expect("the queue").leases.is_empty());
}
