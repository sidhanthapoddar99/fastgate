//! What each word of `pg.sh` does to a server, called in the order and with the variables of a
//! service. The script sees nothing else of this shell, as in a run.

use super::*;
use crate::common::busy::Running;
use std::os::unix::process::CommandExt;

/// The programs that the script needs. Any other of this computer, such as `psql`, it does not find.
const PROGRAMS: [&str; 8] = ["sh", "docker", "cat", "od", "tr", "fold", "sed", "uname"];

/// One server of its own for a test, which ends with it.
struct Server {
    dir: tempfile::TempDir,
    name: String,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.word(&["remove"]).output();
    }
}

/// `sql` as the server's first user.
pub(super) fn admin(server: &str, sql: &str) -> String {
    docker(&[
        "exec", server, "psql", "-XAtqU", "pgsh", "postgres", "-c", sql,
    ])
}

impl Server {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = std::env::var_os("PATH").unwrap();
        fs::create_dir(dir.path().join("bin")).unwrap();
        for program in PROGRAMS {
            let found = std::env::split_paths(&path).map(|folder| folder.join(program));
            let found = found.into_iter().find(|file| file.is_file());
            let found = found.unwrap_or_else(|| panic!("no {program} on PATH"));
            std::os::unix::fs::symlink(found, dir.path().join("bin").join(program)).unwrap();
        }
        write(dir.path(), "pg.sh", &template("scripts/pg.sh"));
        write(dir.path(), "migrations/1_orders.sql", ORDERS);
        write(
            dir.path(),
            "migrations/1_orders.down.sql",
            "DROP TABLE orders;",
        );
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        Self {
            port: free.local_addr().unwrap().port(),
            name: format!("words-{}", fastgate_base::RunId::generate()),
            dir,
        }
    }

    /// A server that is ready for copies of the orders.
    fn seeded() -> Self {
        let server = Self::new();
        for words in [
            &["start", "max_prepared_transactions=4"][..],
            &["migrate", "migrations"],
            &["seed"],
        ] {
            run(&mut server.word(words));
        }
        server
    }

    fn word(&self, words: &[&str]) -> Command {
        let mut command = Command::new("/bin/sh");
        command.arg("pg.sh").args(words).current_dir(&self.dir);
        let url = format!("postgres://root:secret@127.0.0.1:{}/app", self.port);
        command
            .env_clear()
            .env("PATH", self.dir.path().join("bin"))
            .env("DOCKER_HOST", docker_host())
            .env("DB_NAME", &self.name)
            .env("DATABASE_URL", url)
            .env("FASTGATE_MEMORY", (512 << 20).to_string());
        command
    }

    fn copy(&self, call: &str, copies: u32) -> Command {
        let mut command = self.word(&["copy"]);
        command
            .env("FASTGATE_ENV", self.dir.path().join(call))
            .env("FASTGATE_COPIES", copies.to_string());
        command
    }

    /// The address of the copy `number` of a call.
    fn told(&self, call: &str, number: u32) -> String {
        let file = self.dir.path().join(format!("{call}.{number}"));
        let line = fs::read_to_string(file).unwrap();
        line.strip_prefix("DATABASE_URL=")
            .unwrap()
            .trim()
            .to_owned()
    }

    fn copied(&self, call: &str) -> String {
        run(&mut self.copy(call, 1));
        self.told(call, 1)
    }

    fn drop(&self, url: &str) -> Command {
        let mut command = self.word(&["drop"]);
        command.env("DATABASE_URL", url);
        command
    }

    /// `sql` signed in with `url`, from inside the container, where the server has its own port.
    fn ask(&self, url: &str, sql: &str) -> Result<String, String> {
        let inside = url.replace(&format!(":{}/", self.port), "/");
        let mut client = Command::new("docker");
        client.args(["exec", &self.name, "psql", "-XAtq", "-v", "ON_ERROR_STOP=1"]);
        let out = client.args(["-c", sql, &inside]).output().unwrap();
        match out.status.success() {
            true => Ok(text(&out)),
            false => Err(stderr(&out)),
        }
    }

    fn admin(&self, sql: &str) -> String {
        admin(&self.name, sql)
    }

    /// Waits until this holds of one of the server's sessions.
    fn session(&self, child: &mut Running, what: &str) {
        let sql = format!("SELECT count(*) > 0 FROM pg_stat_activity WHERE {what}");
        until_beside(child, what, || self.admin(&sql) == "t");
    }

    fn copies(&self) -> String {
        self.admin("SELECT datname FROM pg_database WHERE datname LIKE 'copy%'")
    }

    /// Lets Linux end one process of the server.
    fn starve(&self) {
        let mut hungry = Command::new("docker");
        hungry.args(["exec", &self.name, "tail", "/dev/zero"]);
        let out = hungry.output().unwrap();
        assert_eq!(out.status.code(), Some(137), "{}", stderr(&out));
    }

    fn there(&self) -> bool {
        let name = format!("name=^/{}$", self.name);
        !docker(&["ps", "--all", "--quiet", "--filter", &name]).is_empty()
    }
}

#[track_caller]
fn refused(command: &mut Command) -> String {
    let out = command.output().unwrap();
    assert!(!out.status.success(), "{command:?} passed");
    stderr(&out)
}

/// Whether the command, which has to pass, says that the server was killed.
#[track_caller]
fn tells(command: &mut Command) -> bool {
    text(&run(command)).contains("killed for memory")
}

/// Migrations run as a superuser and may do everything. The login of the copies owns its copy, and
/// is a plain one.
#[test]
fn a_copy_holds_the_data_and_belongs_to_a_plain_login() {
    let server = Server::new();
    let types = "CREATE EXTENSION IF NOT EXISTS pg_trgm; CREATE TYPE size AS ENUM ('small');
        CREATE FUNCTION total() RETURNS bigint LANGUAGE sql AS 'SELECT count(*) FROM orders';";
    write(server.dir.path(), "migrations/2_types.sql", types);
    write(
        server.dir.path(),
        "more.sql",
        "INSERT INTO orders VALUES (3);",
    );
    for words in [
        &["start", "max_connections=30"][..],
        &["migrate", "migrations"],
        &["migrate", "migrations", "app_a"],
        &["schema", "app_b"],
        &["seed", "more.sql"],
    ] {
        run(&mut server.word(words));
    }
    let said = refused(&mut server.word(&["migrate", "migrations", "app.b"]));
    assert!(said.contains("app.b"), "{said}");
    assert_eq!(server.admin("SHOW max_connections"), "30");

    run(&mut server.copy("three", 3));
    let copies = [1, 2, 3].map(|number| server.told("three", number));
    let names = copies
        .each_ref()
        .map(|url| url.rsplit_once("/copy_").unwrap().1);
    let hex = |name: &str| name.len() == 32 && name.bytes().all(|byte| byte.is_ascii_hexdigit());
    assert!(names.iter().all(|name| hex(name)), "{names:?}");
    assert_eq!(BTreeSet::from(names).len(), 3);

    let [one, two, _] = &copies;
    let change = "INSERT INTO orders VALUES (4); ALTER TABLE orders ADD note text;
        ALTER TYPE size ADD VALUE 'large'; CREATE TABLE app_a.own (); CREATE TABLE app_b.own ();
        SELECT total()";
    assert_eq!(server.ask(one, change).unwrap(), "4");
    assert_eq!(server.ask(two, "SELECT total()").unwrap(), "3");
    let rights = "SELECT rolsuper OR rolcreatedb OR rolcreaterole FROM pg_roles
        WHERE rolname = current_user";
    assert_eq!(server.ask(one, rights).unwrap(), "f");
    let (_, at) = one.rsplit_once('/').unwrap();
    let start = one.replace(at, "start_data");
    let said = server.ask(&start, "SELECT 1").unwrap_err();
    assert!(
        said.contains("not currently accepting connections"),
        "{said}"
    );

    // What a fixture does that makes a database for each test itself.
    server.admin("CREATE DATABASE mine TEMPLATE start_data OWNER tests");
    let mine = one.replace(at, "mine");
    let change = "INSERT INTO orders VALUES (4); SELECT total()";
    assert_eq!(server.ask(&mine, change).unwrap(), "4");
}

/// A prepared transaction and an open session both keep a database.
#[test]
fn a_drop_ends_what_the_test_left_and_may_repeat() {
    let server = Server::seeded();
    let url = server.copied("one");
    let left = "BEGIN; INSERT INTO orders VALUES (3); PREPARE TRANSACTION 'it''s left'";
    server.ask(&url, left).unwrap();
    let name = url.rsplit_once('/').unwrap().1;
    let mut open = Command::new("docker");
    open.args(["exec", &server.name, "psql", "-U", "pgsh", name]);
    let open = open.args(["-c", "SELECT pg_sleep(600)"]);
    let mut open = piped(open);
    server.session(&mut open, "wait_event = 'PgSleep'");
    for _ in 0..2 {
        run(&mut server.drop(&url));
        assert_eq!(server.copies(), "");
        assert_eq!(server.admin("SELECT count(*) FROM pg_prepared_xacts"), "0");
    }
    assert!(!open.wait().unwrap().success(), "the open session ended");
    let said = refused(&mut server.word(&["drop"]));
    assert!(said.contains("names no copy"), "{said}");
}

/// PostgreSQL starts anew when it loses a process, and lets nobody in until then.
#[test]
fn a_drop_waits_for_a_server_that_starts_anew() {
    let server = Server::seeded();
    let url = server.copied("one");
    let lost = "SELECT pid FROM pg_stat_activity WHERE backend_type = 'checkpointer'";
    let lost = server.admin(lost);
    // The first call comes right after the loss.
    let bin = server.dir.path().join("own");
    let once = server.dir.path().join("once");
    let client = format!(
        r#"#!/bin/sh
[ -e '{once}' ] || {{ : > '{once}'; kill='kill -KILL {lost};'; }}
exec docker exec --interactive --env PGPASSWORD {name} sh -c "${{kill-}} "'exec psql "$@"' sh "$@"
"#,
        once = once.display(),
        name = server.name,
    );
    fs::create_dir(&bin).unwrap();
    crate::common::write_script(&bin.join("psql"), &client);
    let tools = server.dir.path().join("bin");
    let path = format!("{}:{}", bin.display(), tools.display());
    run(server.drop(&url).env("PATH", path));
    assert!(once.exists());
    assert_eq!(server.copies(), "");
}

/// The SQL of a killed call can run on inside the server. The name came first, so the drop finds it.
#[test]
fn a_copy_killed_half_way_makes_nothing_after_its_drop() {
    let server = Server::seeded();
    let lock = "BEGIN; LOCK pg_database IN SHARE MODE; SELECT pg_sleep(4)";
    let mut holder = Command::new("docker");
    holder.args([
        "exec",
        &server.name,
        "psql",
        "-XqU",
        "pgsh",
        "postgres",
        "-c",
        lock,
    ]);
    let mut holder = piped(&mut holder);
    server.session(&mut holder, "wait_event = 'PgSleep'");
    let mut copy = piped(server.copy("half", 1).process_group(0));
    server.session(
        &mut copy,
        "query LIKE 'create database%' AND wait_event_type = 'Lock'",
    );
    let group = rustix::process::Pid::from_child(&copy);
    rustix::process::kill_process_group(group, rustix::process::Signal::KILL).unwrap();
    copy.wait().unwrap();
    run(&mut server.drop(&server.told("half", 1)));
    holder.wait().unwrap();
    assert_eq!(server.copies(), "");
    server.copied("next");
}

/// A server that is gone took its copies along, so a drop has nothing to do. A Docker that does not
/// answer proves nothing.
#[test]
fn an_end_passes_when_the_server_is_gone_and_fails_when_nobody_can_tell() {
    let server = Server::seeded();
    let url = server.copied("one");
    run(&mut server.word(&["ready"]));
    let nowhere = "unix:///nonexistent/docker.sock";
    refused(server.drop(&url).env("DOCKER_HOST", nowhere));
    refused(server.word(&["remove"]).env("DOCKER_HOST", nowhere));
    // A Docker that answers but cannot remove.
    let real = server.dir.path().join("bin/docker");
    let bin = server.dir.path().join("broken");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" != rm ] || exit 1\nexec {} \"$@\"\n",
        real.display()
    );
    fs::create_dir(&bin).unwrap();
    crate::common::write_script(&bin.join("docker"), &script);
    let path = format!("{}:{}", bin.display(), real.parent().unwrap().display());
    refused(server.word(&["remove"]).env("PATH", path));
    assert!(server.there());

    docker(&["kill", &server.name]);
    refused(&mut server.word(&["ready"]));
    refused(&mut server.copy("two", 1));
    assert!(!tells(&mut server.drop(&url)));
    for _ in 0..2 {
        run(&mut server.word(&["remove"]));
        assert!(!server.there());
    }
    run(&mut server.drop(&url));
}

/// The server goes on, so only a drop can tell why a test was red. It does so once, however soon it
/// comes, and a command that fails later has another reason.
#[test]
fn a_kill_for_memory_is_told_once() {
    let server = Server::seeded();
    let [one, two] = ["one", "two"].map(|call| server.copied(call));
    assert!(!tells(&mut server.drop(&one)), "nothing was killed yet");
    server.starve();
    assert!(tells(&mut server.drop(&two)));
    run(&mut server.word(&["ready"]));
    let three = server.copied("three");
    assert!(!tells(&mut server.drop(&three)), "it was made after that");
    let said = refused(&mut server.word(&["migrate", "nowhere"]));
    assert!(!said.contains("killed"), "{said}");
    server.starve();
    let said = refused(&mut server.word(&["migrate", "nowhere"]));
    assert!(said.contains("killed for memory"), "{said}");

    // It stops by itself, which Docker still shows with the old kill.
    docker(&["stop", &server.name]);
    let said = refused(&mut server.word(&["ready"]));
    assert!(!said.contains("killed"), "{said}");
}

/// A server that was killed as a whole says so from Docker's answer.
#[test]
fn a_server_that_died_for_memory_says_so() {
    let server = Server::seeded();
    let url = server.copied("one");
    // Its first process is the one that Linux takes first.
    let first = "echo 1000 > /proc/1/oom_score_adj; tail /dev/zero";
    let mut hungry = Command::new("docker");
    hungry.args(["exec", &server.name, "sh", "-c", first]);
    assert!(!hungry.output().unwrap().status.success());
    let running = ["inspect", "--format", "{{.State.Running}}", &server.name];
    until("the server is gone", || docker(&running) == "false");
    let said = refused(&mut server.word(&["ready"]));
    assert!(said.contains("killed for memory"), "{said}");
    assert!(tells(&mut server.drop(&url)));
}

/// A project that is gone leaves no server behind, and a test that is quiet for long keeps its own.
#[test]
fn an_unused_server_stops_itself() {
    let server = Server::new();
    let script = template("scripts/pg.sh");
    assert_eq!(script.matches("sleep 1800").count(), 1);
    write(
        server.dir.path(),
        "pg.sh",
        &script.replace("sleep 1800", "sleep 1"),
    );
    run(&mut server.word(&["start"]));
    let mut open = Command::new("docker");
    open.args(["exec", &server.name, "psql", "-U", "pgsh", "app"]);
    run(open.args(["-c", "SELECT pg_sleep(5)"]));
    let state = "{{.State.Running}} {{.State.ExitCode}}";
    let state = || docker(&["inspect", "--format", state, &server.name]);
    until("the unused server stops", || state() == "false 0");
}

/// A `psql` of this computer starts faster than one in the container. Whoever puts one on PATH chose
/// it, but for Debian's script, which looks for the newest at each start.
#[test]
fn the_sql_goes_through_this_computers_psql() {
    let server = Server::seeded();
    let bin = server.dir.path().join("own");
    let log = server.dir.path().join("calls");
    let client = format!(
        "#!/bin/sh\necho call >> '{}'\nexec docker run --rm --interactive --network host \
         --env PGPASSWORD --entrypoint psql postgres:19.0 \"$@\"\n",
        log.display()
    );
    fs::create_dir(&bin).unwrap();
    crate::common::write_script(&bin.join("psql"), &client);
    let path = format!(
        "{}:{}",
        bin.display(),
        server.dir.path().join("bin").display()
    );
    run(server.copy("one", 1).env("PATH", &path));
    run(server.drop(&server.told("one", 1)).env("PATH", &path));
    assert_eq!(server.copies(), "");
    assert_eq!(fs::read_to_string(&log).unwrap(), "call\ncall\n");

    let mount = format!("{}:/skill:ro", server.dir.path().display());
    let used = |setup: &str| {
        let setup = format!(
            "cd /tmp; rm -r /usr/lib/postgresql/*
            printf '#!/bin/sh\\ncat > /dev/null; echo \"$0\" >> /tmp/used\\n' > fake; chmod +x fake
            {setup}; sh /skill/pg.sh drop; cat used"
        );
        let url = "DATABASE_URL=postgres://root:secret@127.0.0.1:1/copy_0";
        let mut machine = vec!["run", "--rm", "--volume", &mount, "--env", url];
        machine.extend([
            "--env",
            "DB_NAME=none",
            "--entrypoint",
            "sh",
            "postgres:19.0",
        ]);
        machine.extend(["-c", &setup]);
        docker(&machine)
    };
    let debian = "cp fake /usr/bin/psql; for v in 9.6 16 17 next; do
        mkdir -p /usr/lib/postgresql/$v/bin; cp fake /usr/lib/postgresql/$v/bin/psql; done";
    assert_eq!(used(debian), "/usr/lib/postgresql/17/bin/psql");
    assert_eq!(used("cp fake /usr/bin/psql"), "/usr/bin/psql");
    let own = format!("{debian}; cp fake /usr/local/bin/psql");
    assert_eq!(used(&own), "/usr/local/bin/psql");
}

/// Without `PG_DATA_SIZE` the data folder has no limit of its own: fastgate gives the server its
/// memory, and a second, smaller limit would stop copies that this memory holds.
#[test]
fn only_pg_data_size_limits_the_data_folder() {
    let limit = |size: Option<&str>| {
        let server = Server::new();
        let mut start = server.word(&["start"]);
        run(start.envs(size.map(|size| ("PG_DATA_SIZE", size))));
        let mounted = "{{index .HostConfig.Tmpfs \"/data\"}}";
        docker(&["inspect", "--format", mounted, &server.name])
    };
    assert_eq!(limit(None), "");
    assert_eq!(limit(Some("200m")), "size=200m");
}

/// When `/data` runs out of space, `pg.sh` names `PG_DATA_SIZE` and `at-once`, once per fill, and
/// an unrelated error after it does not repeat it.
#[test]
fn a_full_data_folder_names_pg_data_size_and_at_once() {
    let tiny = Server::new();
    let said = refused(tiny.word(&["start"]).env("PG_DATA_SIZE", "4m"));
    for word in ["PG_DATA_SIZE", "at-once"] {
        assert!(said.contains(word), "start missing {word}: {said}");
    }

    let server = Server::new();
    write(
        server.dir.path(),
        "big.sql",
        "CREATE TABLE blob (d text);\n\
         ALTER TABLE blob ALTER COLUMN d SET STORAGE EXTERNAL;\n\
         INSERT INTO blob SELECT repeat('x', 1000000) FROM generate_series(1, 12);\n",
    );
    for words in [
        &["start"][..],
        &["migrate", "migrations"],
        &["seed", "big.sql"],
    ] {
        run(server.word(words).env("PG_DATA_SIZE", "120m"));
    }
    let said = refused(server.copy("full", 6).env("PG_DATA_SIZE", "120m"));
    for word in ["PG_DATA_SIZE", "at-once"] {
        assert!(said.contains(word), "copy missing {word}: {said}");
    }
    let unrelated = refused(
        server
            .word(&["migrate", "nowhere"])
            .env("PG_DATA_SIZE", "120m"),
    );
    assert!(
        !unrelated.contains("PG_DATA_SIZE"),
        "unrelated failure should not blame full data folder: {unrelated}"
    );
}
