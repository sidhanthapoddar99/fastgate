//! Real queue and Docker, with a local scratch image and no network pull. Every limit here only ends a
//! test that hangs, because a full machine makes each call to Docker slow.
use super::*;
use std::fs;

const SERVER: &str = r#"package main
import ("net";"fmt";"net/http";"os")
func main() {
    if os.Getenv("MODE")!="fixture" {panic("missing service environment")}
    http.HandleFunc("/ready",func(w http.ResponseWriter,r *http.Request){w.WriteHeader(204)})
    http.HandleFunc("/once",func(w http.ResponseWriter,r *http.Request){
        f,e:=os.OpenFile("/private/marker",os.O_CREATE|os.O_EXCL|os.O_WRONLY,0600)
        if e!=nil {http.Error(w,"dirty",409);return};f.Close()
        b,_:=os.ReadFile("/version");fmt.Fprint(w,string(b))
    })
    ln,err:=net.Listen("tcp",":8080");if err!=nil{panic(err)};fmt.Println("ready");panic(http.Serve(ln,nil))
}"#;

const CLIENT: &str = r#"import http.client,os
assert os.environ["HOST"] == "127.0.0.1"
assert os.environ["ENDPOINT"] == os.environ["HOST"] + ":" + os.environ["PORT"]
conn=http.client.HTTPConnection(os.environ["ENDPOINT"],timeout=60)
conn.request("GET","/once")
reply=conn.getresponse()
assert reply.status == 200, reply.status
with open(os.environ["LOG"],"ab") as f: f.write(reply.read())
"#;

fn docker() -> Command {
    let mut command = Command::new("docker");
    command.args(["--host", "unix:///var/run/docker.sock"]);
    command
}

fn checked(cmd: &mut Command) {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{cmd:?}: {}", stderr(&out));
}

struct Images(String);

impl Drop for Images {
    fn drop(&mut self) {
        for tag in ["current", "one", "two"] {
            let _ = docker()
                .args(["image", "rm", &format!("{}:{tag}", self.0)])
                .output();
        }
    }
}

impl Images {
    fn make(dir: &Path) -> Self {
        let images = Self(format!("resources-{}", fastgate_base::RunId::generate()));
        fs::write(dir.join("server.go"), SERVER).unwrap();
        checked(
            Command::new("go")
                .current_dir(dir)
                .env("CGO_ENABLED", "0")
                .args(["build", "-o", "server", "server.go"]),
        );
        for tag in ["one", "two"] {
            fs::write(dir.join("version"), tag).unwrap();
            checked(Command::new("tar").current_dir(dir).args([
                "-cf",
                "image.tar",
                "server",
                "version",
            ]));
            checked(docker().current_dir(dir).args([
                "image",
                "import",
                "image.tar",
                &format!("{}:{tag}", images.0),
            ]));
        }
        images.point("one");
        images
    }

    fn point(&self, tag: &str) {
        checked(docker().args([
            "tag",
            &format!("{}:{tag}", self.0),
            &format!("{}:current", self.0),
        ]));
    }
}

const RECIPE: &str = r#"inputs: [service.py]
identity:
  run: [docker, --host, 'unix:///var/run/docker.sock', image, inspect, --format, '{{{{.Id}}}}', 'IMAGE:current']
start:
  - run: [/usr/bin/python3, service.py, start]
ready:
  - run: [/usr/bin/python3, service.py, ready]
stop:
  - run: [/usr/bin/python3, service.py, stop]
"#;

// This fixture owns one private anonymous volume and saves its exact ID
// immediately after creation. Never use a wildcard or a project-wide removal.
const SERVICE: &str = r#"import json,os,subprocess,sys
from pathlib import Path
d=Path(os.environ['FASTGATE_DIR'])
token=os.environ['FASTGATE_ID']
name='resources-'+token
host=['docker','--host','unix:///var/run/docker.sock']
log=Path('EVENTS')
def docker(*args):
    return subprocess.check_output(host+list(args),text=True).strip()
def event(s):
    with log.open('a') as f: print(s,file=f)
def inspect(cid):
    data=json.loads(docker('container','inspect',cid))[0]
    assert data['Id']==cid and data['Name']=='/'+name
    assert data['Config']['Labels']['owner']==token
    [mount]=data['Mounts']
    assert mount['Type']=='volume' and mount['Destination']=='/private'
    return mount['Name']
def save(cid):
    volume=inspect(cid)
    assert len(volume)==64 and len(cid)==64
    (d/'id').write_text(cid+' '+volume)
    event('made '+cid+' '+volume)
def stop():
    if (log.parent/'borrower').exists():
        import fcntl
        with (log.parent/'borrower').open() as handle:
            fcntl.flock(handle,fcntl.LOCK_EX|fcntl.LOCK_NB)
            event('borrower retired')
    if not (d/'id').exists():
        cid=docker('ps','-aq','--no-trunc','--filter','label=owner='+token)
        if not cid: raise RuntimeError('create outcome unknown')
        save(cid)
    cid,volume=(d/'id').read_text().split()
    if docker('ps','-aq','--no-trunc','--filter','id='+cid):
        assert inspect(cid)==volume
        docker('stop','-t','2',cid)
        docker('rm',cid)
    if (log.parent/'interrupt').exists():
        event('volume pending')
        raise RuntimeError('interrupted after removal')
    if docker('volume','ls','-q','--filter','name=^'+volume+'$'):
        docker('volume','rm',volume)
    event('gone '+cid+' '+volume)
def start():
    cid=docker('create','--pull=never','--name',name,'--label','owner='+token,'-e','MODE=fixture','-v','/private','-p','127.0.0.1::8080',os.environ['FASTGATE_IDENTITY'],'/server')
    if (log.parent/'lost').exists():
        event('reply lost '+cid+' '+inspect(cid))
        raise RuntimeError('lost reply')
    save(cid)
    docker('start',cid)
def ready():
    cid,volume=(d/'id').read_text().split()
    assert inspect(cid)==volume
    proc=subprocess.Popen(host+['logs','--follow',cid],stdout=subprocess.PIPE)
    try: assert proc.stdout.readline()==b'ready\n'
    finally:
        proc.terminate()
        proc.wait()
    endpoint=docker('port',cid,'8080/tcp')
    addr,port=endpoint.split(':')
    assert addr=='127.0.0.1'
    Path(os.environ['FASTGATE_ENV']).write_text('ENDPOINT='+endpoint+'\nHOST='+addr+'\nPORT='+port+'\n')
try:
    dict(start=start,ready=ready,stop=stop)[sys.argv[1]]()
except Exception as err:
    event(str(err))
    raise
"#;

fn project(image: &str, log: &Path, events: &Path) -> Project {
    let recipe = RECIPE.replace("IMAGE", image);
    let script = SERVICE.replace("EVENTS", events.to_str().unwrap());
    let run = format!(
        "runner='command'\ncommand=['/usr/bin/python3','client.py']\ncache-inputs='declared'\nreads=['client.py']\ntimeout='150s'\nenv={{LOG='{}'}}",
        log.display()
    );
    let targets =
        format!("paths=['client.py']\nresources=['web']\n[target.a]\n{run}\n[target.b]\n{run}");
    let p = Project::new(&[
        ("fastgate.toml", ""),
        ("client.py", CLIENT),
        ("service.py", &script),
        (".fastgate/resources/team/web.yaml", &recipe),
        (".fastgate/boundaries/api.toml", &targets),
    ]);
    common::commit(p.dir.path(), "private external resource");
    p
}

fn retired(events: &Path, expected: usize) {
    let text = fs::read_to_string(events).unwrap();
    let created: Vec<_> = text
        .lines()
        .filter_map(|l| l.strip_prefix("made "))
        .collect();
    assert_eq!(created.len(), expected, "{text}");
    for pair in created {
        assert!(text.contains(&format!("gone {pair}")), "{text}");
        let (id, volume) = pair.split_once(' ').unwrap();
        for args in [["container", "inspect", id], ["volume", "inspect", volume]] {
            let out = docker().args(args).output().unwrap();
            assert!(
                !out.status.success() && stderr(&out).to_lowercase().contains("no such"),
                "{out:?}"
            );
        }
    }
}

fn with_service(check: impl FnOnce(&Project, &Images, &Path, &Path, &[(&str, &str)])) {
    let tools = tempfile::tempdir().unwrap();
    let dir = tools.path();
    let images = Images::make(dir);
    let log = dir.join("marker");
    let events = dir.join("events");
    let p = project(&images.0, &log, &events);
    let runtime = common::fixture::runtime();
    let scratch = common::scratch_runtime(runtime.path());
    let env = [
        ("MISE_OFFLINE", "1"),
        ("FASTGATE_PRIVATE_QUEUE", runtime.path().to_str().unwrap()),
        ("FG_TEST_RUNTIME", scratch.to_str().unwrap()),
    ];
    check(&p, &images, &log, &events, &env);
}

#[test]
fn private_writes_anonymous_volumes_hits_and_moved_tags() {
    with_service(|p, images, log, events, env| {
        let run = || {
            let (doc, out) = p.json(&["run", "a", "b", "--json"], env);
            assert!(
                out.status.success(),
                "{doc} {:?}",
                fs::read_to_string(events)
            );
            doc
        };
        run();
        assert_eq!(fs::read_to_string(log).unwrap(), "oneone");
        retired(events, 2);
        common::assert_reused(&run(), &["a", "b"]);
        retired(events, 2);
        images.point("two");
        run();
        assert_eq!(fs::read_to_string(log).unwrap(), "oneonetwotwo");
        retired(events, 4);
    });
}

#[test]
fn cancellation_retires_the_test_before_the_exact_external_instance() {
    use std::net::{TcpListener, TcpStream};
    with_service(|p, _, _, events, env| {
        let notice = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = notice.local_addr().unwrap();
        let client = format!(
            "{CLIENT}\nimport socket,fcntl,signal\nfrom pathlib import Path\nlock=(Path(os.environ['LOG']).parent/'borrower').open('w')\nfcntl.flock(lock,fcntl.LOCK_EX)\nif not os.fork():signal.pause()\nsocket.create_connection(('127.0.0.1',{}),150).recv(1)\n",
            addr.port()
        );
        fs::write(p.dir.path().join("client.py"), client).unwrap();
        common::commit(p.dir.path(), "cancel a private service");
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let result = p.run(&["run", "a", "--json"], env);
                let _ = TcpStream::connect(addr);
                result
            });
            let (socket, _) = notice.accept().unwrap();
            let (status, out) = p.json(&["resources", "status", "--json"], env);
            assert!(
                out.status.success() && status["resources"][0]["state"] == "registered",
                "{status} {:?}",
                fs::read_to_string(events)
            );
            let (gc, out) = p.json(&["resources", "gc", "--json"], env);
            assert!(
                out.status.success() && gc["resources"] == serde_json::json!([]),
                "{gc}"
            );
            let (queue, _) = p.json(&["queue", "--json"], env);
            let run = queue["queue"]["running"][0]["run"].as_str().unwrap();
            let (cancel, out) = p.json(&["queue", "cancel", run, "--json"], env);
            assert!(out.status.success(), "{cancel}");
            let result = worker.join().unwrap();
            drop(socket);
            assert!(!result.status.success());
            let proof = fs::read_to_string(events).unwrap();
            assert!(
                proof.contains("borrower retired")
                    && proof.contains("gone ")
                    && !proof.contains("temporarily unavailable"),
                "{proof}"
            );
            let (gc, out) = p.json(&["resources", "gc", "--json"], env);
            assert!(
                out.status.success(),
                "{gc} {:?}",
                fs::read_to_string(events)
            );
            retired(events, 1);
        });
    });
}

#[test]
fn lost_create_reply_and_interrupted_volume_retirement_reconcile_by_exact_id() {
    with_service(|p, _, _, events, env| {
        let dir = events.parent().unwrap();
        for path in ["lost", "interrupt"] {
            fs::write(dir.join(path), "").unwrap();
        }
        let (doc, out) = p.json(&["run", "a", "--json"], env);
        assert!(!out.status.success(), "{doc}");
        let before = fs::read_to_string(events).unwrap();
        assert!(
            before.contains("reply lost ") && before.contains("volume pending"),
            "{before}"
        );
        let volume = before
            .lines()
            .find_map(|s| s.strip_prefix("made "))
            .unwrap()
            .split_once(' ')
            .unwrap()
            .1;
        let held = docker()
            .args(["volume", "inspect", volume])
            .output()
            .unwrap()
            .status
            .success();
        let (status, _) = p.json(&["resources", "status", "--json"], env);
        fs::remove_file(dir.join("interrupt")).unwrap();
        let (gc, out) = p.json(&["resources", "gc", "--json"], env);
        assert!(
            out.status.success(),
            "{gc} {:?}",
            fs::read_to_string(events)
        );
        retired(events, 1);
        assert!(
            held && status["resources"][0]["state"] == "retained",
            "{status}"
        );
        assert_eq!(gc["resources"][0]["state"], "retired", "{gc}");
    });
}
