use super::*;
use crate::test_fixture::Fixture as Owner;
use std::path::PathBuf;
use std::process::Command;

const IMAGE: &str = "postgres:19.0-alpine";

/// The generation the tests start, so a test can take a name the start will want.
const GENERATION: &str = "0a1b2c3d";

const PASSWORD: &str = "a-password-of-the-tests";

struct Fixture {
    owner: Owner,
    db_dir: PathBuf,
    dir: PathBuf,
    tag: String,
    identity: Identity,
    image: String,
    spec: Spec,
}

impl Fixture {
    fn new(shards: u16) -> Self {
        Self::with(|spec| spec.shards = shards)
    }

    fn with(change: impl FnOnce(&mut Spec)) -> Self {
        let owner = Owner::new().expect("private broker fixture");
        let db_dir = owner.path().join("db");
        let tag = home_tag(&db_dir);
        let image = docker::image_id(IMAGE).expect("the test PostgreSQL image");
        let mut spec = Spec {
            image: IMAGE.into(),
            initdb_args: vec!["--no-data-checksums".into()],
            settings: vec![],
            container_named: false,
            shards: 1,
            max_connections: 32,
            memory: "256m".into(),
            tmpfs: "128m".into(),
        };
        change(&mut spec);
        let identity = Identity::new(
            &image,
            &spec.initdb_args,
            &spec.all_settings(),
            &spec.layout(),
        );
        let dir = db_dir.join(identity.as_str());
        std::fs::create_dir_all(&dir).expect("server folder");
        Self {
            owner,
            db_dir,
            dir,
            tag,
            identity,
            image,
            spec,
        }
    }

    /// A container of this server's image on `network`, that should answer on `port`.
    fn container(&self, network: Network, port: u16, settings: &[String]) -> Shard {
        let launch = docker::Launch {
            name: &format!("{}{}-{port}", ident::CONTAINER_PREFIX, self.tag),
            image_id: &self.image,
            home_label: &self.tag,
            identity: self.identity.as_str(),
            network,
            port,
            user: USER,
            password: PASSWORD,
            initdb_args: &self.spec.initdb_args,
            settings,
            memory: &self.spec.memory,
            tmpfs: &self.spec.tmpfs,
        };
        let id = docker::start(&launch, &self.db_dir, None).expect("a container");
        Shard {
            container: launch.name.to_owned(),
            container_id: id.expect("a free port"),
            port,
        }
    }

    /// Whether each container of this home is on the machine's own network.
    fn on_host(&self) -> Vec<bool> {
        let found = docker::list(&self.tag).unwrap();
        let modes = found.iter().map(|container| {
            let out = Command::new("docker")
                .args(["inspect", "--format", "{{.HostConfig.NetworkMode}}"])
                .arg(&container.id)
                .output()
                .expect("docker inspect");
            out.stdout.trim_ascii() == b"host"
        });
        modes.collect()
    }

    fn occupy_second_name(&self) -> String {
        let name = format!(
            "{}{tag}-{identity}-1-{GENERATION}",
            ident::CONTAINER_PREFIX,
            tag = self.tag,
            identity = self.identity
        );
        let out = Command::new("docker")
            .args([
                "create",
                "--rm",
                "--name",
                &name,
                "--memory",
                &self.spec.memory,
                "--label",
            ])
            .arg(format!("{}={}-collision", docker::HOME_LABEL, self.tag))
            .arg("--label")
            .arg(format!("{}={}", docker::IDENTITY_LABEL, self.identity))
            .arg("--label")
            .arg(self.owner.label())
            .arg(&self.image)
            .output()
            .expect("docker create");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout)
            .expect("container ID")
            .trim()
            .to_owned()
    }

    fn assert_unpublished(&self) {
        assert!(
            docker::list(&self.tag).unwrap().is_empty(),
            "no owned shard remains"
        );
        assert!(
            !self.dir.join("server.json").exists(),
            "no record was published"
        );
    }
}

#[test]
fn a_second_shard_name_collision_retires_only_the_started_shard() {
    let fixture = Fixture::new(2);
    let collision = fixture.occupy_second_name();
    let error = start_with_setup(
        (&fixture.db_dir, &fixture.dir),
        (&fixture.identity, &fixture.image, GENERATION),
        &fixture.spec,
        None,
        |shard, password| set_up(shard, password, crate::owners::DEFAULT_IDLE).map(drop),
    )
    .expect_err("the second name belongs to a different container");
    assert_eq!(error.code.id, code::NAME_TAKEN.id, "{error}");
    fixture.assert_unpublished();
    assert!(docker::inspect(&collision).unwrap().is_some());
}

#[test]
fn a_setup_failure_retires_every_started_shard() {
    let fixture = Fixture::new(2);
    let error = start_with_setup(
        (&fixture.db_dir, &fixture.dir),
        (&fixture.identity, &fixture.image, GENERATION),
        &fixture.spec,
        None,
        |shard, password| {
            let running = docker::list(&fixture.tag).unwrap();
            assert_eq!(running.iter().filter(|item| item.running).count(), 2);
            management(shard.port, password)
                .and_then(|mut conn| conn.execute("SELECT 1 / 0"))
                .map_err(|error| sql_error("set up the rollback fixture", &error))
        },
    )
    .expect_err("PostgreSQL refused setup");
    assert_eq!(error.code.id, code::SQL_FAILED.id, "{error}");
    assert!(error.cause.contains("division by zero"), "{error}");
    fixture.assert_unpublished();
}

#[test]
fn database_server_debug_omits_the_login() {
    let fixture = Fixture::new(1);
    let server = crate::server::ensure(&fixture.db_dir, &fixture.spec).unwrap();
    assert!(!format!("{server:?}").contains(&server.password));
}

#[test]
fn an_empty_server_can_never_grant_connections() {
    let fixture = Fixture::new(1);
    let mut server = crate::server::ensure(&fixture.db_dir, &fixture.spec).unwrap();
    server.record.shards.clear();
    assert!(crate::capacity::Grant::workers(&server).is_err());
}

/// Whether this machine's Docker gives a container the machine's own network.
fn shares_network() -> bool {
    docker::shares_loopback(&docker::engine().expect("Docker"))
}

fn soon() -> Instant {
    Instant::now() + READY_WAIT
}

/// The server stands on the machine's own network where Docker has it, and there nobody comes in
/// without its password.
#[test]
fn a_server_on_the_machines_network_asks_every_user_for_its_password() {
    let fixture = Fixture::new(2);
    let server = crate::server::ensure(&fixture.db_dir, &fixture.spec).unwrap();
    assert_eq!(fixture.on_host(), [shares_network(); 2]);
    for (index, shard) in server.record.shards.iter().enumerate() {
        server.management(index).expect("the password opens it");
        for role in [USER, "postgres", "fastgate_case"] {
            let mut target = crate::server::target(shard.port, "", ident::MANAGEMENT_DB);
            target.user = role.into();
            let refused = wire::Conn::connect(&target).map(drop);
            let refused = refused.expect_err("nobody else comes in");
            assert!(
                matches!(&refused, wire::PgError::Server { code, .. } if code == "28P01"),
                "{role}: {refused:?}"
            );
        }
        let seen = docker::inspect(&shard.container_id).unwrap().unwrap();
        assert_eq!(seen.port, Some(shard.port), "a later run finds it");
        let socket = format!(".s.PGSQL.{}", shard.port);
        for folder in ["/run/postgresql", "/var/run/postgresql", "/tmp"] {
            let socket = Path::new(folder).join(&socket);
            assert!(!socket.exists(), "{} is on this machine", socket.display());
        }
    }
}

/// The image's own settings can open a way in that nothing before the start shows, such as a Unix
/// socket in the network itself. The server then runs with a published port, alone.
#[test]
fn a_server_that_the_sign_ins_do_not_prove_starts_again_with_a_published_port() {
    let fixture = Fixture::with(|spec| {
        let sockets = "--set=unix_socket_directories=/var/run/postgresql,@fastgate-test";
        spec.initdb_args.push(sockets.into());
    });
    assert!(cfg!(not(target_os = "linux")) || fixture.spec.may_share_network());
    let server = crate::server::ensure(&fixture.db_dir, &fixture.spec).unwrap();
    assert_eq!(fixture.on_host(), [false]);
    let mut conn = server.management(0).unwrap();
    let said = conn.query("SHOW unix_socket_directories").unwrap();
    assert!(said[0][0].as_deref().unwrap().contains("@fastgate-test"));
}

#[test]
fn a_project_that_names_its_servers_container_finds_postgresql_on_its_own_port() {
    let fixture = Fixture::with(|spec| spec.container_named = true);
    let _server = crate::server::ensure(&fixture.db_dir, &fixture.spec).unwrap();
    assert_eq!(fixture.on_host(), [false]);
}

/// Another program can take the port between the pick and PostgreSQL's own look at it. The server
/// then takes the next one, still on the machine's network.
#[test]
fn a_port_that_goes_while_the_server_starts_costs_only_another_port() {
    if !shares_network() {
        eprintln!("this Docker has no container on the machine's network");
        return;
    }
    // PostgreSQL looks at the port about a second after its container is there. On a very busy
    // machine it can be first, and then this try showed nothing.
    let shown = (0..5).any(|_| {
        let fixture = Fixture::new(1);
        std::thread::scope(|scope| {
            let taker = scope.spawn(|| {
                let made = loop {
                    let found = docker::list(&fixture.tag).unwrap();
                    let made = found.first().map(|made| docker::inspect(&made.id).unwrap());
                    if let Some(port) = made.flatten().and_then(|made| made.port) {
                        break port;
                    }
                };
                Some((made, std::net::TcpListener::bind(("127.0.0.1", made)).ok()?))
            });
            let server = crate::server::ensure(&fixture.db_dir, &fixture.spec).unwrap();
            let Some((taken, _held)) = taker.join().unwrap() else {
                return false;
            };
            assert_eq!(fixture.on_host(), [true]);
            assert_ne!(server.record.shards[0].port, taken);
            server.management(0).expect("it answers");
            true
        })
    });
    assert!(shown, "PostgreSQL always took its port first");
}

/// Each way a try on the machine's network can end besides a proof, as its container shows it.
#[test]
fn a_try_on_the_machines_network_ends_as_soon_as_its_container_says_so() {
    if !shares_network() {
        eprintln!("this Docker has no container on the machine's network");
        return;
    }
    let fixture = Fixture::new(1);
    let wait = |shard: &Shard| {
        let started = Instant::now();
        let tried = host::wait_ready(shard, PASSWORD, soon()).unwrap();
        assert!(
            started.elapsed() < READY_WAIT / 2,
            "{tried:?} took its time"
        );
        tried
    };
    let free = || {
        let ports = std::iter::repeat_with(|| random_port().unwrap());
        ports
            .take(100)
            .find(|port| host::is_free(*port, &[]))
            .unwrap()
    };

    // Another program holds the port, so PostgreSQL ends.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    std::thread::spawn(move || taken.incoming().for_each(drop));
    let shard = fixture.container(Network::Host, port, &[]);
    assert_eq!(wait(&shard), Tried::PortTaken);
    assert!(docker::inspect(&shard.container_id).unwrap().is_none());

    // It ends for a reason of its own.
    let shard = fixture.container(Network::Host, free(), &["no_such_setting=1".into()]);
    let tried = wait(&shard);
    assert!(
        matches!(&tried, Tried::Unfit(why) if why.contains("ended by itself")),
        "{tried:?}"
    );

    // It answers in a network that is not this machine's.
    let mut shard = fixture.container(Network::Published, free(), &[]);
    shard.port = free();
    let tried = wait(&shard);
    assert!(
        matches!(&tried, Tried::Unfit(why) if why.contains("outside")),
        "{tried:?}"
    );

    // Another program runs beside it.
    let shard = fixture.container(Network::Host, free(), &[]);
    assert_eq!(wait(&shard), Tried::Ready);
    let beside = Command::new("docker")
        .args(["exec", "-d", &shard.container_id, "sleep", "300"])
        .status();
    assert!(beside.unwrap().success());
    let tried = wait(&shard);
    assert!(
        matches!(&tried, Tried::Unfit(why) if why.contains("runs sleep")),
        "{tried:?}"
    );
}
