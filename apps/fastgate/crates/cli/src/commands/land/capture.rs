use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::Instant;

pub(super) struct Log(File);

impl Log {
    pub(super) fn create(path: &Path) -> io::Result<Self> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map(Self)
    }

    pub(super) fn replace_probe(path: &Path) -> io::Result<Self> {
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("the postsubmit log has no folder"))?;
        tempfile::NamedTempFile::new_in(dir)?
            .persist(path)
            .map(Self)
            .map_err(|why| why.error)
    }

    pub(super) fn run(&mut self, cmd: &mut Command) -> io::Result<ExitStatus> {
        let (stdout, stderr) = self.streams()?;
        cmd.stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .status()
    }

    pub(super) fn streams(&self) -> io::Result<(Stdio, Stdio)> {
        Ok((self.0.try_clone()?.into(), self.0.try_clone()?.into()))
    }

    pub(super) fn line(&mut self, line: &str) -> io::Result<()> {
        writeln!(self.0, "{line}")
    }
}

pub(super) fn millis(since: Instant) -> u64 {
    since.elapsed().as_millis().try_into().unwrap_or(u64::MAX)
}

pub(super) fn rungs(path: &Path) -> BTreeMap<String, u64> {
    let Ok(file) = File::open(path) else {
        return BTreeMap::new();
    };
    let mut timings = BTreeMap::new();
    let mut input = BufReader::new(file);
    let mut line = Vec::new();
    // Read only timing records; raw tool output stays in the log.
    while input
        .read_until(b'\n', &mut line)
        .is_ok_and(|count| count != 0)
    {
        extract(&line, &mut timings);
        line.clear();
    }
    timings
}

fn extract(line: &[u8], times: &mut BTreeMap<String, u64>) {
    if line.starts_with(b"{\"schema_version\"") {
        let Ok(doc) = serde_json::from_slice::<serde_json::Value>(line) else {
            return;
        };
        if doc["command"] == "gate"
            && let Some(rungs) = doc["rungs"].as_array()
        {
            for rung in rungs {
                if let (Some(name), Some(time)) =
                    (rung["name"].as_str(), rung["elapsed_ms"].as_u64())
                {
                    times.insert(name.to_owned(), time);
                }
            }
        }
    } else if let Ok(text) = std::str::from_utf8(line)
        && let Some(marker) = text.strip_prefix("fastgate-rung-ms ")
        && let Some((name, duration)) = marker.trim_end().split_once(' ')
        && matches!(name, "lint" | "typecheck" | "test" | "check")
        && let Ok(duration) = duration.parse()
    {
        times.insert(name.to_owned(), duration);
    }
}
