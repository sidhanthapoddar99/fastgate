//! Tells a target's [`Running`] which cases a tool's results say run now.

use super::line::{CaseKey, Event, time};
use crate::case::CaseId;
use crate::running::Running;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

pub(super) struct Telling {
    running: Arc<Running>,
    /// The cases that started and have not ended.
    open: HashSet<CaseId>,
    /// The case that runs in each file, of a tool that says no end of it.
    now: HashMap<(String, Option<String>), CaseId>,
}

impl Telling {
    pub(super) fn new(running: &Arc<Running>) -> Self {
        Self {
            running: Arc::clone(running),
            open: HashSet::new(),
            now: HashMap::new(),
        }
    }

    pub(super) fn hear(&mut self, event: &Event) {
        match event {
            Event::Begin(key) => self.began(key),
            Event::Case(case) => {
                self.ended(&case.key.id());
                let setup = case.setup_ms.and_then(time);
                let whole = case.ms.and_then(time).unwrap_or_default();
                let tests = whole.saturating_sub(setup.unwrap_or_default());
                self.running.tested(tests, setup);
            }
            Event::Now(now) => {
                self.leaves(&now.key.place());
                self.now.insert(now.key.place(), now.key.id());
                self.began(&now.key);
            }
            Event::File(end) => {
                self.leaves(&(end.file.clone(), end.project.clone()));
                let setup = end.setup_ms.and_then(time);
                self.running.tested(Duration::ZERO, setup);
            }
            Event::Setup { name, ms, times } => {
                let took = time(*ms).unwrap_or_default();
                self.running.part(name.clone(), took, *times);
            }
            _ => {}
        }
    }

    fn began(&mut self, key: &CaseKey) {
        self.running.began(key.id());
        self.open.insert(key.id());
    }

    fn ended(&mut self, id: &CaseId) {
        self.running.ended(id);
        self.open.remove(id);
    }

    /// What ran in the file is over.
    fn leaves(&mut self, place: &(String, Option<String>)) {
        if let Some(last) = self.now.remove(place) {
            self.ended(&last);
        }
    }
}

/// The tool ended, so a case that still ran has no end.
impl Drop for Telling {
    fn drop(&mut self) {
        self.open.iter().for_each(|id| self.running.cut(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::Events;
    use std::io::Write;

    /// The cases that run after each of `lines`, in the order of their names, and those that the
    /// tool's end cut off.
    fn after(lines: &[&str]) -> (Vec<Vec<String>>, Vec<String>) {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("events");
        let mut file = std::fs::File::create(&path).expect("a file");
        let running = Arc::<Running>::default();
        let mut events = Events::follow(&path).telling(&running);
        let start = r#"{"t":"start","v":1,"tool":"t","version":"1","root":"/r"}"#;
        let mut all = Vec::new();
        for line in [&start].into_iter().chain(lines) {
            writeln!(file, "{line}").expect("a line");
            events.more(&mut |_| {}).expect("lines that it knows");
            all.push(running.names());
        }
        drop(events);
        assert!(running.names().is_empty(), "no case outlives its tool");
        (all.split_off(1), running.cut_off())
    }

    #[test]
    fn a_case_runs_from_its_begin_to_its_end() {
        let (all, left) = after(&[
            r#"{"t":"begin","file":"a.py","name":"one"}"#,
            r#"{"t":"begin","file":"b.py","name":"two"}"#,
            r#"{"t":"case","file":"a.py","name":"one","outcome":"failed"}"#,
        ]);
        assert_eq!(
            all,
            [
                vec!["a.py one"],
                vec!["a.py one", "b.py two"],
                vec!["b.py two"]
            ]
        );
        assert_eq!(left, ["b.py two"]);
    }

    /// pytest says the setup of each case, and Vitest and Jest that of each file. The parts of two
    /// processes add up.
    #[test]
    fn the_setup_of_each_tool_adds_up_apart_from_its_tests() {
        let told = |lines: &[&str]| {
            let running = Arc::<Running>::default();
            let mut telling = Telling::new(&running);
            for line in lines {
                telling.hear(&serde_json::from_str(line).expect("a line"));
            }
            drop(telling);
            running.times().setup.map(|setup| {
                let ms = |time: Duration| time.as_millis();
                let most = setup.most.map(|m| (m.name, ms(m.took), m.times));
                (ms(setup.setup), ms(setup.tests), most)
            })
        };
        let pytest = told(&[
            r#"{"t":"case","file":"a.py","name":"one","outcome":"passed","ms":900,"setup_ms":700}"#,
            r#"{"t":"case","file":"a.py","name":"two","outcome":"passed","ms":100,"setup_ms":0}"#,
            r#"{"t":"file","file":"a.py","ms":5000,"finished":true}"#,
            r#"{"t":"setup","name":"db","ms":300,"times":2}"#,
            r#"{"t":"setup","name":"app","ms":350,"times":1}"#,
            r#"{"t":"setup","name":"db","ms":100,"times":1}"#,
        ]);
        assert_eq!(pytest, Some((700, 300, Some(("db".into(), 400, 3)))));
        let vitest = told(&[
            r#"{"t":"case","file":"a.js","name":"one","outcome":"passed","ms":50}"#,
            r#"{"t":"file","file":"a.js","ms":450,"setup_ms":400,"finished":true}"#,
        ]);
        assert_eq!(vitest, Some((400, 50, None)));
        let silent = told(&[
            r#"{"t":"case","file":"a.js","name":"one","outcome":"passed","ms":50}"#,
            r#"{"t":"file","file":"a.js","ms":450,"finished":true}"#,
        ]);
        assert_eq!(silent, None);
    }

    #[test]
    fn what_runs_now_replaces_only_the_case_of_the_same_file() {
        let (all, left) = after(&[
            r#"{"t":"now","file":"a.js","own":false}"#,
            r#"{"t":"now","file":"a.js","name":"one","own":false}"#,
            r#"{"t":"now","file":"b.js","name":"two","own":true}"#,
            r#"{"t":"now","file":"a.js","name":"three"}"#,
            r#"{"t":"file","file":"b.js","ms":1,"finished":true}"#,
            r#"{"t":"case","file":"a.js","name":"three","outcome":"passed"}"#,
        ]);
        assert_eq!(
            all,
            [
                vec!["a.js"],
                vec!["a.js one"],
                vec!["a.js one", "b.js two"],
                vec!["a.js three", "b.js two"],
                vec!["a.js three"],
                vec![],
            ]
        );
        assert!(left.is_empty());
    }
}
