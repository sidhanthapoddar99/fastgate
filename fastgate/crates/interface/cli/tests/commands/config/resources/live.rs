//! A service in a real container, with a local scratch image and no network pull. Every limit here
//! only ends a test that hangs, because a full machine makes each call to Docker slow.
use super::workers::{Barrier, Env, GC, cancel, edit, passed, with_files};
use super::*;
use std::fs;

/// Keeps a folder for each copy in the volume. A copy can be used once.
const SERVER: &str = r#"package main
import ("net";"fmt";"net/http";"os")
func answer(w http.ResponseWriter, e error) {
    if e!=nil {http.Error(w,e.Error(),409);return}
    b,_:=os.ReadFile("/version");fmt.Fprint(w,string(b))
}
func main() {
    if os.Getenv("MODE")!="fixture" {panic("missing service environment")}
    at:=func(r *http.Request) string {return "/private/"+r.URL.Query().Get("copy")}
    http.HandleFunc("/ready",func(w http.ResponseWriter,r *http.Request){answer(w,nil)})
    http.HandleFunc("/make",func(w http.ResponseWriter,r *http.Request){answer(w,os.Mkdir(at(r),0700))})
    http.HandleFunc("/once",func(w http.ResponseWriter,r *http.Request){answer(w,os.Mkdir(at(r)+"/used",0700))})
    http.HandleFunc("/end",func(w http.ResponseWriter,r *http.Request){
        _,e:=os.Stat(at(r));if e==nil {e=os.RemoveAll(at(r))};answer(w,e)
    })
    ln,err:=net.Listen("tcp",":8080");if err!=nil{panic(err)};panic(http.Serve(ln,nil))
}"#;

const CLIENT: &str = r#"import http.client,os
assert os.environ["HOST"] == "127.0.0.1"
assert os.environ["ENDPOINT"] == os.environ["HOST"] + ":" + os.environ["PORT"]
conn=http.client.HTTPConnection(os.environ["ENDPOINT"],timeout=60)
conn.request("GET","/once?copy="+os.environ["COPY"])
reply=conn.getresponse()
assert reply.status == 200, reply.status
with open(os.environ["STATE"]+"/marker","ab") as f: f.write(reply.read())
"#;

const SERVICE: &str = "\
services:
  web:
    request: { NAME: name }
    args: { tag: one }
    env: { STATE: 'ROOT', IMAGE: 'IMAGES:{tag}' }
    run: [/usr/bin/python3, service.py, run]
    ready: [/usr/bin/python3, service.py, ready]
    refresh:
      run: [/usr/bin/python3, service.py, copy]
      cleanup: [/usr/bin/python3, service.py, end]
    cleanup: [/usr/bin/python3, service.py, remove]
    export: [ENDPOINT, HOST, PORT, COPY]
";

const CHECK: &str = "    type: test
    run: [/usr/bin/python3, client.py]
    env: { STATE: 'ROOT' }
    reads: [client.py]
    limit: 150s
";

// The container has a name that no other one has, and one volume without a name. Both are looked up
// by it and taken away by their whole ID. Never use a wildcard or a removal of all.
const SCRIPT: &str = r#"import fcntl,json,os,subprocess,sys,urllib.request
from pathlib import Path
name=os.environ['NAME']
state=Path(os.environ['STATE'])
host=['docker','--host','unix:///var/run/docker.sock']
def docker(*args):
    return subprocess.check_output(host+list(args),text=True).strip()
def event(*words):
    with (state/'events').open('a') as f: print(*words,file=f)
def give(**values):
    with open(os.environ['FASTGATE_ENV'],'a') as f:
        for key,value in values.items(): print(key+'='+value,file=f)
def ask(path):
    urllib.request.urlopen('http://'+os.environ['ENDPOINT']+path,timeout=60).read()
def inspect():
    data=json.loads(docker('container','inspect',name))[0]
    assert data['Name']=='/'+name and data['Config']['Labels']['owner']==name
    [mount]=data['Mounts']
    assert mount['Type']=='volume' and mount['Destination']=='/private'
    assert len(mount['Name'])==64 and len(data['Id'])==64
    return data['Id'],mount['Name']
def run():
    docker('create','--pull=never','--name',name,'--label','owner='+name,'-e','MODE=fixture','-v','/private','-p','127.0.0.1::8080',os.environ['IMAGE'],'/server')
    event('made',*inspect())
    docker('start',name)
    endpoint=docker('port',name,'8080/tcp')
    addr,port=endpoint.split(':')
    give(ENDPOINT=endpoint,HOST=addr,PORT=port)
def ready():
    ask('/ready')
def copy():
    own='copy-'+os.urandom(8).hex()
    give(COPY=own)
    ask('/make?copy='+own)
    event('copy',own)
def end():
    if (state/'borrower').exists():
        with (state/'borrower').open() as handle:
            fcntl.flock(handle,fcntl.LOCK_EX|fcntl.LOCK_NB)
            event('borrower retired')
    ask('/end?copy='+os.environ['COPY'])
    event('ended',os.environ['COPY'])
def remove():
    cid,volume=inspect()
    docker('stop','-t','2',cid)
    docker('rm',cid)
    docker('volume','rm',volume)
    event('gone',cid,volume)
dict(run=run,ready=ready,copy=copy,end=end,remove=remove)[sys.argv[1]]()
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

const TAGS: [&str; 2] = ["one", "two"];

struct Images(String);

impl Drop for Images {
    fn drop(&mut self) {
        for tag in TAGS {
            let image = format!("{}:{tag}", self.0);
            let _ = docker().args(["image", "rm", &image]).output();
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
        for tag in TAGS {
            fs::write(dir.join("version"), tag).unwrap();
            let pack = ["-cf", "image.tar", "server", "version"];
            checked(Command::new("tar").current_dir(dir).args(pack));
            let image = format!("{}:{tag}", images.0);
            let import = ["image", "import", "image.tar", &image];
            checked(docker().current_dir(dir).args(import));
        }
        images
    }
}

/// Three groups with a fresh copy each, and the last one wants a server of its own.
fn with_service(check: impl FnOnce(&Project, &Path, Env)) {
    let build = tempfile::tempdir().unwrap();
    let images = Images::make(build.path());
    let service = SERVICE.replace("IMAGES", &images.0);
    let uses = ["", "", ", args: { tag: two }"];
    let checks = ["a", "b", "other"].iter().zip(uses);
    let checks = checks.map(|(name, more)| {
        format!("  {name}:\n{CHECK}    resources: [live.web: {{ refresh: true{more} }}]\n")
    });
    let checks = checks.collect::<String>();
    let checks = format!("paths: [client.py]\ncustom:\n{checks}");
    let files = [
        (".fastgate/resources/live.yaml", service.as_str()),
        (".fastgate/boundaries/api.yaml", checks.as_str()),
        ("service.py", SCRIPT),
        ("client.py", CLIENT),
    ];
    with_files(&files, check);
}

fn events(state: &Path) -> String {
    fs::read_to_string(state.join("events")).unwrap_or_default()
}

/// Every container that was made is gone with its volume, and there were as many as `expected`.
fn gone(state: &Path, expected: usize) {
    let text = events(state);
    let made: Vec<_> = text
        .lines()
        .filter_map(|line| line.strip_prefix("made "))
        .collect();
    assert_eq!(made.len(), expected, "{text}");
    for pair in made {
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

#[test]
fn groups_share_a_container_and_another_image_makes_another_one() {
    with_service(|p, state, env| {
        let count = |word: &str| events(state).matches(word).count();
        let marker = || fs::read_to_string(state.join("marker")).unwrap();
        let both = &["run", "api.a", "api.b", "--json"][..];
        passed(p, both, env);
        assert_eq!(marker(), "oneone");
        assert_eq!((count("made "), count("copy "), count("ended ")), (1, 2, 2));

        let before = events(state);
        common::assert_reused(&passed(p, both, env), &["api.a", "api.b"]);
        assert_eq!(events(state), before, "a pass starts nothing");

        passed(p, &["run", "api.other", "--json"], env);
        assert_eq!(marker(), "oneonetwo");
        assert_eq!((count("made "), count("gone ")), (2, 0));
        passed(p, GC, env);
        gone(state, 2);
    });
}

/// The test holds a lock, and a process that it left behind holds it too.
const HOLDS: &str = r#"
import socket,fcntl,signal
lock=open(os.environ['STATE']+'/borrower','w')
fcntl.flock(lock,fcntl.LOCK_EX)
if not os.fork():signal.pause()
peer=socket.create_connection(('127.0.0.1',PORT),150)
peer.settimeout(None)
peer.sendall(b'x')
peer.recv(1)
"#;

#[test]
fn a_cancelled_run_ends_its_test_before_the_copy_that_the_test_used() {
    with_service(|p, state, env| {
        let barrier = Barrier::new();
        let holds = HOLDS.replace("PORT", &barrier.port.to_string());
        edit(p, "client.py", CLIENT, &format!("{CLIENT}{holds}"));
        let args = ["run", "api.a", "--json"];
        std::thread::scope(|scope| {
            let run = scope.spawn(|| barrier.beside(|| p.run(&args, env)));
            let held = barrier.reached();
            let status = passed(p, &["resources", "status", "--json"], env);
            let rows = status["resources"].as_array().unwrap();
            let registered = rows.iter().all(|row| row["state"] == "registered");
            assert!(rows.len() == 2 && registered, "{status:#}");
            let gc = passed(p, GC, env);
            assert_eq!(gc["resources"], serde_json::json!([]), "{gc:#}");
            cancel(p, env);
            let out = run.join().unwrap();
            drop(held);
            assert!(!out.status.success(), "{}", common::stdout(&out));
        });
        let text = events(state);
        assert!(text.contains("borrower retired\nended copy-"), "{text}");
        assert!(!text.contains("gone "), "the service stays: {text}");
        passed(p, GC, env);
        gone(state, 1);
    });
}
