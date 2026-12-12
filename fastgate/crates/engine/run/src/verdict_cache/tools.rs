//! Runs the questions a language asks its own tools while it keys a pass, in the target's
//! environment and nothing else, each at most once per phase: once while the run looks passes
//! up, and once again after its commands, before it stores any.

use crate::language::ToolQuery;
use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long one question may take. A tool that stalls, such as Cargo waiting on a lock another
/// build holds, makes the target run fresh instead of holding the run.
const LIMIT: Duration = Duration::from_secs(20);

/// The most a tool may print. A larger answer is refused, never cut.
const MAX_BYTES: u64 = 32 << 20;

type Asked = (ToolQuery, Vec<(String, String)>);

/// Each question's answer, by the question and the environment it ran in.
#[derive(Default)]
pub(super) struct Answers(BTreeMap<Asked, Result<String, String>>);

impl Answers {
    pub(super) fn ask(
        &mut self,
        query: &ToolQuery,
        env: &BTreeMap<String, String>,
    ) -> Result<String, String> {
        let asked = (query.clone(), env.clone().into_iter().collect());
        self.0
            .entry(asked)
            .or_insert_with(|| run(query, env))
            .clone()
    }
}

fn run(query: &ToolQuery, env: &BTreeMap<String, String>) -> Result<String, String> {
    let _tools = fastgate_base::trace::span("cache_tool_probe");
    let failed = |why: &str| format!("`{} {}` {why}", query.program, query.args.join(" "));
    let mut command = Command::new(&query.program);
    command
        .args(&query.args)
        .current_dir(&query.cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child =
        fastgate_base::launch::spawn(&mut command).map_err(|_| failed("could not start"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| failed("gave no output"))?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let end = Instant::now() + LIMIT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() < end => {
                fastgate_base::trace::record_poll_wakeup();
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(None) => break Err(failed("did not finish in time")),
            Err(_) => break Err(failed("could not be waited for")),
        }
    };
    let status = match status {
        Ok(status) => status,
        Err(why) => {
            // The reader is left to end with the pipe, so a descendant that holds it open
            // cannot hold the run.
            let _ = child.kill();
            let _ = child.wait();
            return Err(why);
        }
    };
    let bytes = reader
        .join()
        .map_err(|_| failed("output could not be read"))?
        .map_err(|_| failed("output could not be read"))?;
    if !status.success() {
        return Err(failed("did not succeed"));
    }
    if bytes.len() as u64 > MAX_BYTES {
        return Err(failed("printed more than the key reads"));
    }
    String::from_utf8(bytes).map_err(|_| failed("printed text that is not UTF-8"))
}
