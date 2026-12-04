use super::*;
use fastgate_home::{Located, Source};
use tempfile::TempDir;

fn fixture() -> (TempDir, Home, ProjectId) {
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-runtime");
    fs::create_dir_all(&runtime).unwrap();
    let directory = tempfile::tempdir_in(runtime).unwrap();
    let home = Home::open(&Located {
        path: directory.path().join("home"),
        source: Source::Variable,
    })
    .unwrap();
    (directory, home, ProjectId::explicit("speculation").unwrap())
}

#[test]
fn only_the_service_writes_the_cpu_and_hit_counts() {
    let (_directory, home, project) = fixture();
    let producer = origin(&RunId::generate());
    let mut service = Telemetry::bind(&home).unwrap();
    service.record_run(&project, Some(1_254_800));
    service.record_run(&project, None);
    notify_hit(&home, &project, "ordinary-pass");
    notify_hit(&home, &project, &producer);
    assert!(!home.path(Area::Queue).join(FILE).exists());

    service.tick().unwrap();
    assert_eq!(
        read(home.root()).unwrap().projects[project.as_str()],
        Metrics {
            runs: 2,
            cpu_usec: 1_254_800,
            unmeasured_runs: 1,
            foreground_hits: 1,
        }
    );

    notify_hit(&home, &project, &producer);
    service.tick().unwrap();
    assert_eq!(
        read(home.root()).unwrap().projects[project.as_str()].foreground_hits,
        1
    );
    service.flush().unwrap();
    assert_eq!(
        read(home.root()).unwrap().projects[project.as_str()].foreground_hits,
        2
    );
    drop(service);

    let mut restarted = Telemetry::bind(&home).unwrap();
    restarted.record_run(&project, Some(56));
    restarted.flush().unwrap();
    assert_eq!(
        read(home.root()).unwrap().projects[project.as_str()].cpu_usec,
        1_254_856
    );
}

#[test]
fn absent_service_and_invalid_notices_create_no_snapshot() {
    let (_directory, home, project) = fixture();
    let producer = origin(&RunId::generate());
    notify_hit(&home, &project, &producer);
    assert!(!home.path(Area::Queue).join(FILE).exists());

    let mut service = Telemetry::bind(&home).unwrap();
    socket::send(home.root(), &[b'x'; MAX_PACKET + 20]).unwrap();
    socket::send(home.root(), format!("bad/path\0{producer}").as_bytes()).unwrap();
    socket::send(home.root(), b"speculation\0pregate-").unwrap();
    service.flush().unwrap();
    assert!(!home.path(Area::Queue).join(FILE).exists());
}

#[test]
fn the_home_has_only_one_live_receiver() {
    let (_directory, home, _project) = fixture();
    let service = Telemetry::bind(&home).unwrap();
    assert!(matches!(
        Telemetry::bind(&home),
        Err(error) if error.kind() == io::ErrorKind::AddrInUse
    ));
    drop(service);
    assert!(Telemetry::bind(&home).is_ok());
}
