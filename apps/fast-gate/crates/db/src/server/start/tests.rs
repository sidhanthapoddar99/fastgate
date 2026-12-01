use super::*;
use std::path::PathBuf;
use std::process::Command;

const IMAGE: &str = "postgres:19.0-alpine";

struct Fixture {
    _temp: tempfile::TempDir,
    db_dir: PathBuf,
    dir: PathBuf,
    tag: String,
    identity: Identity,
    image: String,
    spec: Spec,
    collision: Option<String>,
}

impl Fixture {
    fn new(shards: u16) -> Self {
        let temp = tempfile::tempdir().expect("private broker fixture");
        let db_dir = temp.path().join("db");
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
            _temp: temp,
            db_dir,
            dir,
            tag,
            identity,
            image,
            spec,
            collision: None,
        }
    }

    fn occupy_second_name(&mut self) {
        let name = format!(
            "{}{tag}-{identity}-1",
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
            .arg(&self.image)
            .output()
            .expect("docker create");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        self.collision = Some(
            String::from_utf8(out.stdout)
                .expect("container ID")
                .trim()
                .to_owned(),
        );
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

impl Drop for Fixture {
    fn drop(&mut self) {
        // Clean up even when a regression leaves a shard behind. The tag belongs to this tempdir.
        if let Ok(shards) = docker::list(&self.tag) {
            for shard in shards {
                let _ = docker::remove(&shard.id, &self.tag, self.identity.as_str());
            }
        }
        if let Some(id) = self.collision.as_deref() {
            let _ = docker::remove(
                id,
                &format!("{}-collision", self.tag),
                self.identity.as_str(),
            );
        }
    }
}

#[test]
fn a_second_shard_name_collision_retires_only_the_started_shard() {
    let mut fixture = Fixture::new(2);
    fixture.occupy_second_name();
    let error = start(
        &fixture.db_dir,
        &fixture.dir,
        &fixture.identity,
        &fixture.image,
        &fixture.spec,
    )
    .expect_err("the second name belongs to a different container");
    assert_eq!(error.code.id, code::NAME_TAKEN.id, "{error}");
    fixture.assert_unpublished();
    assert!(
        docker::inspect(fixture.collision.as_deref().unwrap())
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_setup_failure_retires_every_started_shard() {
    let fixture = Fixture::new(2);
    let error = start_with_setup(
        &fixture.db_dir,
        &fixture.dir,
        &fixture.identity,
        &fixture.image,
        &fixture.spec,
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
