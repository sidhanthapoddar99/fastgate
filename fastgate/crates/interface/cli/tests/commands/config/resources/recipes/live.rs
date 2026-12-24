//! The recipes against the machine's Docker. The Redis image is pulled when it is missing. Every limit
//! here only ends a test that hangs, because a full machine makes each call to Docker slow.
use super::*;
use std::net::{TcpListener, TcpStream};

const IMAGE: &str = "redis:8.6.10-alpine";
const RECIPES: [&str; 3] = ["compose", "compose-modifier", "docker"];

/// A stack made for development, with everything the modifier must take back.
pub(super) const DEVELOPMENT: &str = r#"services:
  cache:
    container_name: fastgate-recipe-development
    image: ${CACHE_IMAGE:-redis:8.6.10-alpine}
    env_file: [.env]
    restart: unless-stopped
    ports: ["6379:6379"]
    volumes: [cache:/data]
volumes:
  cache:
"#;

/// Counts on the server it was given, which must be empty, and notes that it ran. It asks Docker
/// nothing, because a test that starts Docker itself always runs again.
const CLIENT: &str = r#"import os, socket
address = os.environ["REDIS_URL"].removeprefix("redis://").removesuffix("/0")
host, port = address.split(":")
assert host == "127.0.0.1"
server = socket.create_connection((host, int(port)), 60)
server.sendall(b"INCR n\r\n")
assert server.recv(64) == b":1\r\n"
with open(os.environ["LOG"], "a") as log:
    print(os.environ["RECIPE"], file=log)
if "NOTICE" in os.environ:
    socket.create_connection(("127.0.0.1", int(os.environ["NOTICE"])), 150).recv(1)
"#;

struct Live {
    p: Project,
    runtime: tempfile::TempDir,
    log: PathBuf,
}

impl Live {
    fn new(names: &[&str], extra: &str) -> Self {
        let present = docker(&["image", "inspect", IMAGE]).status.success();
        assert!(present || docker(&["pull", "-q", IMAGE]).status.success());
        let runtime = common::fixture::runtime();
        let log = runtime.path().join("servers");
        let p = project(names, |name| {
            format!(
                "command = ['/usr/bin/python3', 'client.py']\n\
                 cache-inputs = 'declared'\nreads = ['client.py']\ntimeout = '150s'\n\
                 env = {{ RECIPE = '{name}', LOG = '{}'{extra} }}",
                log.display()
            )
        });
        let root = p.dir.path();
        // Compose labels its containers with the folder. The plain one gets the same label here.
        let plain = root.join(".fastgate/resources/docker.yaml");
        if let Ok(text) = fs::read_to_string(&plain) {
            let labelled = format!("--detach, --label, '{}',", folder_label(root));
            fs::write(plain, text.replace("--detach,", &labelled)).unwrap();
        }
        // What each recipe lets its server use.
        let limit = "[resources]\ncontainer-memory = '256MiB'\n";
        common::write(p.home.path(), ".fastgate/fastgate.toml", limit);
        common::write(root, "client.py", CLIENT);
        common::write(root, ".gitignore", ".env\n");
        // Compose reads this file by itself unless a recipe says no. It names no real image.
        common::write(root, ".env", "CACHE_IMAGE=fastgate-recipe-none:1\n");
        common::commit(root, "the recipes");
        Self { p, runtime, log }
    }

    fn json(&self, args: &[&str]) -> (Value, std::process::Output) {
        let runtime = self.runtime.path();
        let scratch = common::scratch_runtime(runtime);
        let env = [
            ("MISE_OFFLINE", "1"),
            ("FASTGATE_PRIVATE_QUEUE", runtime.to_str().unwrap()),
            ("FG_TEST_RUNTIME", scratch.to_str().unwrap()),
        ];
        self.p.json(args, &env)
    }

    /// The recipe of each test that ran so far, after checking that no server is left.
    fn retired(&self) -> Vec<String> {
        self.nothing_left();
        let text = fs::read_to_string(&self.log).unwrap();
        text.lines().map(str::to_owned).collect()
    }

    fn containers(&self) -> usize {
        let label = format!("label={}", folder_label(self.p.dir.path()));
        let out = docker(&["ps", "-aq", "--filter", &label]);
        assert!(out.status.success(), "{}", stderr(&out));
        String::from_utf8(out.stdout).unwrap().lines().count()
    }

    fn nothing_left(&self) {
        assert_eq!(self.containers(), 0);
        let (status, _) = self.json(&["resources", "status", "--json"]);
        assert_eq!(status["resources"], serde_json::json!([]), "{status}");
    }
}

fn folder_label(root: &Path) -> String {
    let label = "com.docker.compose.project.working_dir";
    format!("{label}={}", root.canonicalize().unwrap().display())
}

fn docker(args: &[&str]) -> std::process::Output {
    Command::new("docker").args(args).output().unwrap()
}

#[test]
fn each_recipe_gives_a_clean_server_and_reuses_its_pass_until_its_files_change() {
    let live = Live::new(&RECIPES, "");
    let run = || {
        let (doc, out) = live.json(&["run", "--json"]);
        assert!(out.status.success(), "{doc:#}");
        doc
    };
    run();
    let mut first = live.retired();
    first.sort_unstable();
    assert_eq!(first, RECIPES);
    common::assert_reused(&run(), &RECIPES);
    assert_eq!(live.retired().len(), 3);

    let modifier = live.p.dir.path().join("compose.modifier.yaml");
    let text = fs::read_to_string(&modifier).unwrap();
    fs::write(&modifier, text.replace("size=64m", "size=32m")).unwrap();
    common::commit(live.p.dir.path(), "a smaller data folder");
    common::assert_reused(&run(), &["compose", "docker"]);
    let ran = live.retired();
    assert_eq!((ran.len(), ran[3].as_str()), (4, "compose-modifier"));
}

#[test]
fn a_stack_that_never_gets_healthy_fails_and_leaves_nothing() {
    let live = Live::new(&["compose"], "");
    let file = live.p.dir.path().join("compose.test.yaml");
    let text = fs::read_to_string(&file).unwrap();
    let sick = text
        .replace("[CMD, redis-cli, ping]", "[CMD, 'false']")
        .replace("start_period: 30s", "retries: 1")
        .replace("interval: 5s", "interval: 100ms")
        .replace("      start_interval: 100ms\n", "");
    fs::write(&file, &sick).unwrap();
    common::commit(live.p.dir.path(), "a server that is never healthy");
    let (doc, out) = live.json(&["run", "--json"]);
    assert!(!out.status.success(), "{doc:#}");
    assert!(!live.log.exists(), "the test never started");
    live.nothing_left();
}

#[test]
fn each_stop_can_run_again_after_nothing_is_left() {
    let live = Live::new(&RECIPES, "");
    let root = live.p.dir.path();
    let loaded = load_project(root);
    for name in RECIPES {
        let spec = &loaded.project.resource[name].value;
        assert!(!spec.stop.is_empty(), "{name}");
        for step in spec.stop.iter().chain(&spec.stop) {
            let words: Vec<_> = step
                .run
                .value
                .iter()
                .map(|word| word.replace("{id}", "recipe-none"))
                .collect();
            let mut command = Command::new(&words[0]);
            command.current_dir(root).args(&words[1..]);
            for (key, value) in &step.env {
                command.env(key, &value.value);
            }
            let out = command.output().unwrap();
            assert!(out.status.success(), "{name}: {}", stderr(&out));
        }
    }
}

fn load_project(root: &Path) -> fastgate_workspace::config::Loaded {
    use fastgate_workspace::config::{Find, LoadOptions, PROJECT_FILE, load};
    load(&LoadOptions::files_only(Find::File(
        root.join(PROJECT_FILE),
    )))
    .unwrap()
}

#[test]
fn another_checkout_leaves_a_stack_alone_and_a_cancelled_run_removes_it() {
    let notice = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = notice.local_addr().unwrap();
    let live = Live::new(&["compose"], &format!(", NOTICE = '{}'", addr.port()));
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let result = live.json(&["run", "--json"]);
            let _ = TcpStream::connect(addr);
            result
        });
        let (socket, _) = notice.accept().unwrap();
        let other = Live::new(&["compose"], "");
        let (doc, out) = other.json(&["run", "--json"]);
        assert!(out.status.success(), "{doc:#}");
        assert_eq!(other.retired(), ["compose"]);
        assert_eq!(live.containers(), 1);
        let (queue, _) = live.json(&["queue", "--json"]);
        let run = queue["queue"]["running"][0]["run"].as_str().unwrap();
        let (cancel, out) = live.json(&["queue", "cancel", run, "--json"]);
        assert!(out.status.success(), "{cancel}");
        let (doc, out) = worker.join().unwrap();
        drop(socket);
        assert!(!out.status.success(), "{doc:#}");
    });
    assert_eq!(live.retired(), ["compose"]);
}
