use super::*;
use fastgate_process::client::{self, Capture};
use std::fs;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::time::Duration;

const PROBE_HOME: &str = "FG_TEST_POSTSUBMIT_SCOPE_HOME";
const CAP: u64 = 512 << 20;
const TIMEOUT: Duration = Duration::from_secs(60);
const PROBE: &str = r#"import pathlib, socket
with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as probe:
    probe.sendto(pathlib.Path('/proc/self/cgroup').read_bytes(), '\0' + pathlib.Path.cwd().name)
"#;

#[test]
fn detached_postsubmit_probe_escapes_the_landing_cap() {
    if let Some(home) = std::env::var_os(PROBE_HOME) {
        check_detached_probe(Path::new(&home));
        return;
    }
    if !fastgate_queue::scope::available() {
        return;
    }
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let home = tempfile::Builder::new()
        .prefix("fg-postsubmit-scope-")
        .tempdir_in(target)
        .unwrap();
    fs::write(home.path().join(POSTSUBMIT), PROBE).unwrap();
    let (_, module) = module_path!().split_once("::").unwrap();
    let test = format!("{module}::detached_postsubmit_probe_escapes_the_landing_cap");
    let mut command = Command::new("systemd-run");
    command
        .env(PROBE_HOME, home.path())
        .args([
            "--user",
            "--quiet",
            "--scope",
            "--expand-environment=no",
            "-p",
        ])
        .arg(format!("MemoryMax={CAP}"))
        .args(["-p", "CPUQuota=100%", "--"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", &test]);
    let (status, output) = client::run(&mut command, Capture::Stdout, TIMEOUT).unwrap();
    let output = String::from_utf8_lossy(&output);
    assert!(status.success() && output.contains("1 passed"), "{output}");
}

fn check_detached_probe(home: &Path) {
    let own = fastgate_queue::machine::cgroup::own().unwrap();
    let memory_max = fs::read_to_string(own.join("memory.max")).unwrap();
    assert_eq!(memory_max.trim().parse::<u64>().unwrap(), CAP);
    let address =
        SocketAddr::from_abstract_name(home.file_name().unwrap().as_encoded_bytes()).unwrap();
    let socket = UnixDatagram::bind_addr(&address).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    start_with(home, Path::new("/usr/bin/python3"), POSTSUBMIT).unwrap();
    let mut buffer = [0; 1024];
    let read = socket
        .recv(&mut buffer)
        .expect("detached probe reached its private socket");
    let child = std::str::from_utf8(&buffer[..read]).unwrap();
    assert!(
        child.contains("/fastgatepostsubmit.slice/"),
        "coordinator should run under its own slice, got {child}; landing cgroup {own:?}"
    );
}
