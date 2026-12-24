use super::*;
use crate::test_fixture::Fixture as Owner;
use std::path::PathBuf;
use std::process::Command;

const IMAGE: &str = "postgres:19.0-alpine";

/// The generation the tests start, so a test can take a name the start will want.
const GENERATION: &str = "0a1b2c3d";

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
        let owner = Owner::new().expect("private broker fixture");
        let db_dir = owner.path().join("db");
        let tag = home_tag(&db_dir);
        let image = docker::image_id(IMAGE).expect("the test PostgreSQL image");
        let spec = Spec {
            image: IMAGE.into(),
            initdb_args: vec!["--no-data-checksums".into()],
            settings: vec![],
            shards,
            max_connections: 32,
            memory: "256m".into(),
            tmpfs: "128m".into(),
        };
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
