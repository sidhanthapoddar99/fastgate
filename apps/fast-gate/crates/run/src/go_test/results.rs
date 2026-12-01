//! Keep terminal events for top-level cases. The package and parent test account for subtests.

use super::protocol::{self, Packages};
use crate::{CaseId, CaseResult, Reported, contract::ResultSink};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

const OUTPUT_LIMIT: usize = 8 * 1024;

#[derive(Default)]
pub(super) struct Results {
    pub rows: Vec<CaseResult>,
    pub packages: Packages,
    pub fault: Option<String>,
    failed: BTreeSet<String>,
    output: BTreeMap<CaseId, String>,
}

impl Results {
    pub fn line(&mut self, line: &str, sink: &mut dyn ResultSink) -> bool {
        match self.read(line) {
            Ok(Some(result)) => {
                sink.case(result.clone());
                self.rows.push(result);
            }
            Ok(None) => {}
            Err(why) => {
                self.fault.get_or_insert(why);
            }
        }
        true
    }

    fn read(&mut self, line: &str) -> Result<Option<CaseResult>, String> {
        let event = protocol::read(line)?;
        self.packages.event(&event)?;
        if event.test.is_empty() {
            return Ok(None);
        }
        if event.package.is_empty() {
            return Err("Go reported a test with no package".into());
        }
        let top = event.test.split('/').next().expect("test name");
        let id = CaseId(format!("{} {top}", event.package));
        if event.action == "output" {
            append(self.output.entry(id).or_default(), &event.output);
            return Ok(None);
        }
        if top != event.test {
            return Ok(None);
        }
        let reported = match event.action.as_str() {
            "pass" => Reported::Passed,
            "fail" => Reported::Failed,
            "skip" => Reported::Skipped,
            _ => return Ok(None),
        };
        let duration = event
            .elapsed
            .and_then(|elapsed| Duration::try_from_secs_f64(elapsed).ok());
        let mut row = CaseResult::new(id, reported, duration);
        let output = self.output.remove(&row.id);
        if reported == Reported::Failed {
            self.failed.insert(event.package);
            row.output = output.unwrap_or_default();
        }
        Ok(Some(row))
    }

    pub fn unexplained_failure(&self) -> Option<&str> {
        self.packages
            .failed()
            .find(|name| !self.failed.contains(*name))
    }
}

fn append(before: &mut String, new: &str) {
    let take = new.floor_char_boundary((OUTPUT_LIMIT - before.len()).min(new.len()));
    before.push_str(&new[..take]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_packages_keep_cases_and_subtest_output_with_their_own_package() {
        let mut results = Results::default();
        let rows = [
            r#"{"Action":"start","Package":"example.test/a"}"#,
            r#"{"Action":"start","Package":"example.test/b"}"#,
            r#"{"Action":"output","Package":"example.test/a","Test":"TestSame/sub","Output":"a subtest"}"#,
            r#"{"Action":"output","Package":"example.test/b","Test":"TestSame","Output":"b test"}"#,
            r#"{"Action":"fail","Package":"example.test/b","Test":"TestSame","Elapsed":0.02}"#,
            r#"{"Action":"fail","Package":"example.test/b"}"#,
            r#"{"Action":"fail","Package":"example.test/a","Test":"TestSame/sub","Elapsed":0.01}"#,
            r#"{"Action":"fail","Package":"example.test/a","Test":"TestSame","Elapsed":0.03}"#,
            r#"{"Action":"fail","Package":"example.test/a"}"#,
        ]
        .into_iter()
        .filter_map(|line| results.read(line).expect("Go JSON event"))
        .collect::<Vec<_>>();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id.0, "example.test/b TestSame");
        assert_eq!(rows[0].output, "b test");
        assert_eq!(rows[1].id.0, "example.test/a TestSame");
        assert_eq!(rows[1].output, "a subtest");
        assert_eq!(rows[1].duration, Some(Duration::from_millis(30)));
        assert!(results.unexplained_failure().is_none());
        assert!(results.packages.complete(results.packages.names()).is_ok());
    }
}
