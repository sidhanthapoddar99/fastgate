use super::*;
use crate::language::ToolQuery;
use fastgate_store::Home;
use std::ffi::OsString;
use std::time::Duration;

const WHY: &str = "`tool --version` did not finish in time";

/// Two targets that ask side by side wait once, and a later wait comes on top, also in the process
/// that was told of the first.
#[test]
fn the_time_in_all_counts_what_went_on_side_by_side_once() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let note = |waits: &mut Waits, question: &str, from, to| {
        let words = (String::new(), false);
        waits.note((question.to_owned(), WHY), (at(from), at(to)), words);
    };
    let mut first = Waits::default();
    note(&mut first, "one", 0, 60);
    note(&mut first, "other", 1, 61);
    assert_eq!(first.took(WHY), Some(61_000));

    let mut next = Waits::default();
    next.all.learn(&first.all);
    assert_eq!(next.took(WHY), None, "nobody asked yet");
    assert!(next.in_vain("other", WHY).is_some());
    assert_eq!(next.took(WHY), Some(61_000));
    next.reopen();
    assert!(next.in_vain("other", WHY).is_none());
    note(&mut next, "other", 100, 160);
    assert_eq!(next.took(WHY), Some(121_000));

    // A command ran between two processes, so the later one asks at once.
    let mut last = Waits::default();
    last.all.learn(&next.all);
    last.reopen();
    note(&mut last, "other", 200, 260);
    assert_eq!(last.took(WHY), Some(181_000));
}

/// A tool that never says its version, and writes a line to `starts` each time it is asked.
struct Silent {
    dir: tempfile::TempDir,
    query: ToolQuery,
    env: BTreeMap<String, String>,
}

impl Silent {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = "echo >> starts; echo 'waits for a lock' >&2; exec sleep 30";
        std::fs::write(dir.path().join("version"), script).unwrap();
        let path = crate::verdict_cache::test_path::host();
        Self {
            query: ToolQuery::new("sh", ["version"], dir.path()),
            env: BTreeMap::from([("PATH".to_owned(), path)]),
            dir,
        }
    }

    /// The answers of a process of the run, which waits `limit` for one.
    fn answers(&self, limit: Duration) -> Answers {
        let keys = Home::fixture(self.dir.path().join("home")).case_keys();
        let mut answers = Answers::new(keys.unwrap());
        answers.limit = limit;
        answers
    }

    fn effective(&self) -> Vec<(OsString, OsString)> {
        let env = self.env.iter();
        env.map(|(name, value)| (name.into(), value.into()))
            .collect()
    }

    /// The message of a question that gets `limit`, how long the run waited for it in all, and how
    /// often the tool was asked so far.
    fn asked(&self, answers: &Answers, limit: Duration) -> (String, u64, usize) {
        let effective = self.effective();
        let answer = answers.ask_within(&self.query, &effective, &self.env, limit);
        let why = answer.unwrap_err();
        let said = answers.said_instead(&why).unwrap();
        let starts = std::fs::read_to_string(self.dir.path().join("starts")).unwrap();
        let ms = answers.waits().took(&why).expect("a wait");
        (format!("{why}{said}"), ms, starts.lines().count())
    }
}

/// The next process of the run tells the same, word for word, so a report has the message once.
#[test]
fn a_tool_that_never_answers_is_waited_for_once_until_a_command_ran() {
    let tool = Silent::new();
    // Long enough for a busy machine to start a shell in it.
    let limit = Duration::from_secs(1);
    let first = tool.answers(limit);
    let told = tool.asked(&first, limit);
    let (message, ms, starts) = &told;
    assert!((*ms, *starts) >= (1000, 1) && *starts == 1, "{told:?}");
    for part in [
        "`sh version` did not finish in time",
        "each run waits for it",
        "It said: waits for a lock",
    ] {
        assert!(message.contains(part), "{part}: {message}");
    }
    let handed = serde_json::to_vec(&first.waited()).unwrap();
    let mut worker = tool.answers(limit);
    worker.waited_before(&serde_json::from_slice(&handed).unwrap());
    assert_eq!(tool.asked(&worker, limit), told);
    worker.begin_confirmation();
    assert_eq!(tool.asked(&worker, limit), told);
    // Another tool was installed.
    worker.reset();
    assert_eq!(tool.asked(&worker, limit), told);

    worker.next_phase();
    let (same, both, starts) = tool.asked(&worker, limit);
    assert_eq!((&same, starts), (message, 2));
    assert!(both >= ms + 1000, "the time of both waits: {both} ms");
}

/// A busy machine makes a tool slow. That is no reason to give up on it: one that answers within the
/// time of a question counts as ever, and one with a short time of its own is asked again.
#[test]
fn a_slow_tool_is_not_a_silent_one() {
    let tool = Silent::new();
    let version = tool.dir.path().join("version");
    let silent = std::fs::read(&version).unwrap();
    std::fs::write(&version, "sleep 1; echo tool 1.2.3").unwrap();
    let slow = tool.answers(Duration::from_secs(60));
    let effective = tool.effective();
    let answer = slow.ask(&tool.query, &effective, &tool.env);
    assert_eq!(answer.as_deref(), Ok("tool 1.2.3\n"));
    assert!(slow.waited().is_empty());
    std::fs::write(&version, silent).unwrap();

    let mut first = tool.answers(Duration::from_secs(60));
    let short = Duration::from_secs(1);
    assert_eq!(tool.asked(&first, short).2, 1);
    let mut worker = tool.answers(Duration::from_secs(60));
    worker.waited_before(&first.waited());
    assert_eq!(tool.asked(&worker, short).2, 2);
    first.reset();
    assert_eq!(tool.asked(&first, short).2, 3);
}
