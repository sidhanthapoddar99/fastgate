//! Real queue and Docker, with a local scratch image and no network pull.
mod more;
use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;

const SERVER: &str = r#"package main
import ("fmt";"net/http";"os")
func main() {
    if os.Getenv("MODE")!="fixture" {panic("missing service environment")}
    http.HandleFunc("/ready",func(w http.ResponseWriter,r *http.Request){w.WriteHeader(204)})
    http.HandleFunc("/once",func(w http.ResponseWriter,r *http.Request){
        f,e:=os.OpenFile("/marker",os.O_CREATE|os.O_EXCL|os.O_WRONLY,0600)
        if e!=nil {http.Error(w,"dirty",409);return};f.Close()
        b,_:=os.ReadFile("/version");fmt.Fprint(w,string(b))
    })
    panic(http.ListenAndServe(":8080",nil))
}"#;

const CLIENT: &str = r#"import http.client,os
assert os.environ["HOST"] == "127.0.0.1"
assert os.environ["ENDPOINT"] == os.environ["HOST"] + ":" + os.environ["PORT"]
conn=http.client.HTTPConnection(os.environ["ENDPOINT"],timeout=4)
conn.request("GET","/once")
reply=conn.getresponse()
assert reply.status == 200, reply.status
with open(os.environ["LOG"],"ab") as f: f.write(reply.read())
"#;

fn checked(cmd: &mut Command) {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{cmd:?}: {}", stderr(&out));
}

struct Images(String);

impl Drop for Images {
    fn drop(&mut self) {
        for tag in ["current", "one", "two"] {
            let _ = Command::new("docker")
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
            checked(Command::new("docker").current_dir(dir).args([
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
        checked(Command::new("docker").args([
            "tag",
            &format!("{}:{tag}", self.0),
            &format!("{}:current", self.0),
        ]));
    }
}

fn project(image: &str, log: &Path) -> Project {
    let service = format!(
        "kind: container\nimage: '{image}:current'\nport: 8080\ncommand: ['/server']\nhealth: {{http: '/ready', timeout: '10s'}}\ncontainer-env: {{MODE: 'fixture'}}\nenv: {{ENDPOINT: '{{endpoint}}', HOST: '{{host}}', PORT: '{{port}}'}}"
    );
    let run = format!(
        "runner='command'\ncommand=['python3','client.py']\ncache-inputs='declared'\nreads=['client.py']\nenv={{LOG='{}'}}",
        log.display()
    );
    let targets =
        format!("paths=['client.py']\nresources=['web']\n[target.a]\n{run}\n[target.b]\n{run}");
    let p = Project::new(&[
        ("fastgate.toml", ""),
        ("client.py", CLIENT),
        (".fastgate/resources/team/web.yaml", &service),
        (".fastgate/boundaries/api.toml", &targets),
    ]);
    common::commit(p.dir.path(), "service");
    p
}

fn with_service(check: impl FnOnce(&Project, &Images, &Path, &Path, &[(&str, &str)])) {
    let tools = tempfile::tempdir().unwrap();
    let dir = tools.path();
    let images = Images::make(dir);
    let log = dir.join("marker");
    let p = project(&images.0, &log);
    let client = dir.join("docker");
    let path = std::env::var("PATH").unwrap();
    let real =
        fastgate_base::executable::which(dir, std::ffi::OsStr::new(&path), "docker").unwrap();
    let calls = dir.join("calls");
    fs::write(
        &client,
        format!(
            r#"#!/bin/sh
echo "$*" >> '{0}'
if [ "$3" = pull ]; then
  [ "$5" = '{2}:current' ] || exit 1
  exec '{1}' tag '{2}:one' "$5"
fi
if [ "$3" = create ] && [ -f '{0}.reject' ]; then exit 125; fi
if [ "$3" = create ] && [ -f '{0}.move' ]; then
  mv '{0}.move' '{0}.moved'
  '{1}' tag '{2}:two' '{2}:current' || exit 1
fi
if [ "$3" = rm ] && [ -f '{0}.block' ]; then
  mv '{0}.block' '{0}.refused'
  exit 1
fi
if [ "$3" = info ] && [ -f '{0}.offline' ]; then exit 1; fi
exec '{1}' "$@" 2>> '{0}'
"#,
            calls.display(),
            real.display(),
            images.0
        ),
    )
    .unwrap();
    fs::set_permissions(&client, fs::Permissions::from_mode(0o700)).unwrap();
    let search = format!("{}:{path}", dir.display());
    let runtime = common::fixture::runtime();
    let scratch = common::scratch_runtime(runtime.path());
    let env = [
        ("PATH", search.as_str()),
        // A fixture cannot resolve the account's tools over the network.
        ("MISE_OFFLINE", "1"),
        ("FASTGATE_PRIVATE_QUEUE", runtime.path().to_str().unwrap()),
        ("FG_TEST_RUNTIME", scratch.to_str().unwrap()),
    ];
    check(&p, &images, &log, &calls, &env);
}

#[test]
fn a_prebuilt_container_is_private_and_a_hit_never_starts_one() {
    with_service(|p, images, log, calls, env| {
        let run = |args: &[&str]| {
            let (doc, out) = p.json(args, env);
            if !out.status.success() {
                eprintln!(
                    "docker calls: {}",
                    fs::read_to_string(calls).unwrap_or_default()
                );
            }
            assert!(out.status.success(), "{doc:#}");
            doc
        };
        let both = ["run", "a", "b", "--json"];
        let first = run(&both);
        assert_eq!(fs::read_to_string(log).unwrap(), "oneone", "{first}");
        let initial = fs::read_to_string(calls).unwrap();
        for action in [" create ", " start ", " rm "] {
            assert_eq!(initial.matches(action).count(), 2, "{initial}");
        }
        assert!(!initial.contains(" pull "));
        fs::write(calls, "").unwrap();
        let hit = run(&both);
        common::assert_reused(&hit, &["a", "b"]);
        let unchanged = run(&["plan", "--changed", "HEAD", "--json"]);
        assert_eq!(unchanged["targets"], serde_json::json!([]), "{unchanged}");
        let events = fs::read_to_string(calls).unwrap();
        for action in [" create ", " start ", " rm ", " pull "] {
            assert!(!events.contains(action), "{events}");
        }
        run(&["run", "a", "--no-cache", "--json"]);
        assert_eq!(fs::read_to_string(log).unwrap(), "oneoneone");
        images.point("two");
        let plan = run(&["plan", "--changed", "HEAD", "--json"]);
        assert_eq!(plan["targets"].as_array().unwrap().len(), 2, "{plan}");
        run(&both);
        assert_eq!(fs::read_to_string(log).unwrap(), "oneoneonetwotwo");
    });
}

#[test]
fn a_missing_local_image_is_pulled_only_on_launch_then_the_pass_reuses() {
    with_service(|p, images, log, calls, env| {
        let service = p.dir.path().join(".fastgate/resources/team/web.yaml");
        let text = fs::read_to_string(&service).unwrap();
        fs::write(&service, text.replace("http: '/ready'", "tcp: true")).unwrap();
        common::commit(p.dir.path(), "tcp");
        checked(Command::new("docker").args(["image", "rm", &format!("{}:current", images.0)]));
        let (plan, out) = p.json(&["plan", "--changed", "HEAD", "--json"], env);
        assert!(out.status.success(), "{plan}");
        assert!(
            !fs::read_to_string(calls)
                .unwrap_or_default()
                .contains(" pull ")
        );
        let args = ["run", "a", "--json"];
        let (first, out) = p.json(&args, env);
        assert!(
            out.status.success(),
            "{first:#} calls {}",
            fs::read_to_string(calls).unwrap_or_default()
        );
        let actions = fs::read_to_string(calls).unwrap();
        assert_eq!(actions.matches(" pull ").count(), 1, "{actions}");
        assert_eq!(fs::read_to_string(log).unwrap(), "one");
        let (hit, out) = p.json(&args, env);
        assert!(out.status.success(), "{hit}");
        common::assert_reused(&hit, &["a"]);
        assert_eq!(fs::read_to_string(log).unwrap(), "one");
    });
}

#[test]
fn a_failed_removal_keeps_test_evidence_but_never_stores_a_pass() {
    with_service(|p, _, log, calls, env| {
        let args = ["run", "a", "--json"];
        fs::write(calls.with_extension("block"), "").unwrap();
        let (failed, out) = p.json(&args, env);
        assert!(!out.status.success(), "{failed}");
        assert_eq!(fs::read_to_string(log).unwrap(), "one");
        assert!(calls.with_extension("refused").is_file());
        assert!(
            fs::read_to_string(calls).unwrap().matches(" rm ").count() >= 2,
            "{failed}"
        );
        let (fresh, out) = p.json(&args, env);
        assert!(out.status.success(), "{fresh}");
        assert_eq!(fs::read_to_string(log).unwrap(), "oneone", "{fresh}");
        let (status, out) = p.json(&["resources", "status", "--json"], env);
        assert!(
            out.status.success() && status["resources"] == serde_json::json!([]),
            "{status}"
        );
    });
}

#[test]
fn daemon_failure_and_probe_timeout_do_not_run_the_consumer() {
    with_service(|p, _, log, calls, env| {
        let offline = calls.with_extension("offline");
        fs::write(&offline, "").unwrap();
        let args = ["run", "a", "--json"];
        let (error, out) = p.json(&args, env);
        assert!(!out.status.success() && !log.exists(), "{error}");
        let events = fs::read_to_string(calls).unwrap();
        assert!(
            !events.contains(" pull ") && !events.contains(" create "),
            "{events}"
        );
        fs::remove_file(offline).unwrap();
        let file = p.dir.path().join(".fastgate/resources/team/web.yaml");
        let text = fs::read_to_string(&file).unwrap();
        fs::write(
            file,
            text.replace("/ready", "/not-ready").replace("10s", "2s"),
        )
        .unwrap();
        common::commit(p.dir.path(), "unhealthy");
        let (failed, out) = p.json(&args, env);
        assert!(!out.status.success() && !log.exists(), "{failed}");
        assert!(
            failed.to_string().contains("readiness timed out"),
            "{failed}"
        );
        let events = fs::read_to_string(calls).unwrap();
        assert_eq!(events.matches(" rm ").count(), 1, "{events}");
    });
}
