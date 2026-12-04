//! A speculative file command must credit the same case that the changed gate would run.

use super::{
    GATE, Service, cannot_host_service, configure_project, segments, wait_for_segment, wait_ready,
};
use crate::common::{LIGHT_JOBS, Sample, code, fx_shadow, git, warm::until_hit};
use rustix::fd::OwnedFd;
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;
use serde_json::Value;
use std::{collections::BTreeSet, fs, mem::MaybeUninit, process::Stdio};

const CONFIG: &str = r#"
[target.files]
runner = "command"
threads = 2
owns = ["*.test", "shared.txt", "run.sh"]
per-file = {files = ["*.test"], command = ["/bin/sh", "run.sh", "{file}"]}
"#;
const SCRIPT: &str = r#"
read -r text < "$1" || exit 2
test "$text" = pass || exit 2
read -r probe < ".cut4-probes/${1##*/}" || exit 2
test "$probe" = pass || exit 2
if test "${1##*/}" = reader.test; then
    read -r shared < shared.txt || exit 2
    test "$shared" != fail || exit 2
fi
"#;
const ENV: &[(&str, &str)] = &[
    LIGHT_JOBS,
    ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
    ("PATH", "/usr/bin:/bin"),
    ("LC_CTYPE", "C.UTF-8"),
];

fn fixture() -> Sample {
    let sample = configure_project(Sample::in_target_dir());
    let root = sample.dir.path();
    let config = root.join("fastgate.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{base}\n{CONFIG}")).unwrap();
    let ignore = root.join(".gitignore");
    let rules = fs::read_to_string(&ignore).unwrap_or_default();
    fs::write(ignore, format!("{rules}\n.cut4-probes/\n")).unwrap();
    fs::create_dir(root.join(".cut4-probes")).unwrap();
    for (name, bytes) in [
        (".cut4-probes/reader.test", "pass\n"),
        (".cut4-probes/unrelated.test", "pass\n"),
        ("run.sh", SCRIPT),
        ("reader.test", "pass\n"),
        ("unrelated.test", "pass\n"),
        ("shared.txt", "committed\n"),
    ] {
        fs::write(root.join(name), bytes).unwrap();
    }
    git(
        root,
        &[
            "add",
            "--",
            "fastgate.toml",
            ".gitignore",
            "run.sh",
            "reader.test",
            "unrelated.test",
            "shared.txt",
        ],
    );
    git(root, &["commit", "-qm", "per-file pre-gate fixture"]);
    fx_shadow::enable_reuse(&sample);
    let global = sample.home.path().join("fastgate/fastgate.toml");
    let text = fs::read_to_string(&global).unwrap();
    fs::write(
        global,
        format!("{text}\n[pregate]\nenabled = true\ncheckouts = [{root:?}]\n"),
    )
    .unwrap();
    sample
}

fn foreground(sample: &Sample) -> Value {
    let (doc, output) = sample.json_with_closed_inheritance(GATE, ENV);
    assert_eq!(code(&output), 0, "{doc:#}");
    doc
}

fn file_cache(doc: &Value) -> &Value {
    doc["rungs"][2]["details"]["cache"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|note| note["target"] == "files")
        .unwrap_or_else(|| panic!("no per-file cache note: {doc:#}"))
}

fn serve(sample: &Sample) -> Service {
    let mut service = Service(
        sample
            .command()
            .args(["pregate", "serve"])
            .envs(ENV.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    wait_ready(&mut service);
    service
}

fn watch_operands(sample: &Sample) -> (OwnedFd, i32) {
    let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
    let watch =
        |file| inotify::add_watch(&fd, sample.dir.path().join(file), WatchFlags::OPEN).unwrap();
    let reader = watch(".cut4-probes/reader.test");
    watch(".cut4-probes/unrelated.test");
    (fd, reader)
}

fn opened(fd: &OwnedFd) -> BTreeSet<i32> {
    let mut buffer = [MaybeUninit::uninit(); 4096];
    let mut reader = inotify::Reader::new(fd, &mut buffer);
    let mut opened = BTreeSet::new();
    loop {
        match reader.next() {
            Ok(event) if event.events() == ReadFlags::OPEN => {
                opened.insert(event.wd());
            }
            Ok(event) => panic!("unexpected operand watch event: {:?}", event.events()),
            Err(Errno::AGAIN) => return opened,
            Err(error) => panic!("could not read the operand watches: {error}"),
        }
    }
}

#[test]
fn a_source_edit_pre_gates_only_its_tracked_file_reader() {
    if cannot_host_service() {
        return;
    }
    let sample = fixture();
    let shared = sample.dir.path().join("shared.txt");
    fs::write(&shared, "baseline\n").unwrap();
    until_hit(
        &sample,
        &[],
        || foreground(&sample),
        |doc| file_cache(doc)["decision"] == "hit",
    );
    let service = serve(&sample);
    let (fd, reader) = watch_operands(&sample);
    let cache = sample.home.path().join("fastgate/cache");
    let before = segments(&cache);
    fs::write(shared, "idle edit\n").unwrap();
    wait_for_segment(&cache, before);
    assert_eq!(opened(&fd), [reader].into());
    let doc = foreground(&sample);
    assert_eq!(file_cache(&doc)["decision"], "hit", "{doc:#}");
    assert!(doc["lease"].is_null(), "{doc:#}");
    drop(service);
    let metrics = sample
        .home
        .path()
        .join("fastgate/queue/pregate-insights-v1.json");
    let metric: Value = serde_json::from_slice(&fs::read(metrics).unwrap()).unwrap();
    let rows = metric["projects"].as_object().unwrap();
    assert_eq!(rows.len(), 1, "{metric}");
    let row = rows.values().next().unwrap();
    assert_eq!(row["foreground_hits"], 1, "{metric}");
}
