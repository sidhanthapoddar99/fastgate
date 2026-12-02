//! Nextest can close a binary's suite early on failure and open a new segment.

use crate::case::Reported;
use serde_json::Value;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Counts {
    pub passed: u64,
    pub failed: u64,
    pub ignored: u64,
}

impl Counts {
    pub fn end(event: &Value, failed_end: bool) -> Result<Self, String> {
        let counts = Self {
            passed: field(event, "passed")?,
            failed: field(event, "failed")?,
            ignored: field(event, "ignored")?,
        };
        if failed_end != (counts.failed > 0) {
            return Err("a suite's closing event disagrees with its failure count".to_owned());
        }
        if ["measured", "disabled", "errored"]
            .into_iter()
            .any(|key| event.get(key).is_some_and(|v| v.as_u64() != Some(0)))
        {
            return Err("a suite declared outcomes the stream cannot reconcile".to_owned());
        }
        Ok(counts)
    }

    pub fn observe(&mut self, reported: Reported) {
        match reported {
            Reported::Passed => self.passed += 1,
            Reported::Failed | Reported::TimedOut => self.failed += 1,
            Reported::Skipped => self.ignored += 1,
        }
    }

    fn append_segment(&mut self, segment: Self) -> Result<(), String> {
        self.passed = add(self.passed, segment.passed)?;
        self.failed = add(self.failed, segment.failed)?;
        // An ignored case can be counted again when a failing suite reopens.
        self.ignored = self.ignored.max(segment.ignored);
        Ok(())
    }

    fn total(self) -> Result<u64, String> {
        add(add(self.passed, self.failed)?, self.ignored)
    }
}

fn add(a: u64, b: u64) -> Result<u64, String> {
    a.checked_add(b)
        .ok_or_else(|| "suite counts overflowed".to_owned())
}

fn field(v: &Value, name: &str) -> Result<u64, String> {
    v.get(name)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("a suite event has no valid `{name}` count"))
}

#[derive(Debug, Default)]
pub(super) struct Binary {
    expected: Option<u64>,
    pub open: bool,
    pub counts: Counts,
    filtered_out: u64,
}

impl Binary {
    pub fn start(&mut self, v: &Value) -> Result<(), String> {
        let count = field(v, "test_count")?;
        if self.open || self.expected.is_some_and(|earlier| earlier != count) {
            return Err(
                "a suite started twice or changed its test count between segments".to_owned(),
            );
        }
        self.expected = Some(count);
        self.open = true;
        Ok(())
    }

    pub fn end(&mut self, v: &Value, failed: bool) -> Result<(), String> {
        if !self.open {
            return Err("a suite closed without a matching start".to_owned());
        }
        self.open = false;
        if v.get("filtered_out").is_some() {
            self.filtered_out = self.filtered_out.max(field(v, "filtered_out")?);
        }
        self.counts.append_segment(Counts::end(v, failed)?)
    }

    pub fn consistent(&self, stopped: bool, check_totals: bool) -> Result<(), String> {
        if self.open {
            return Err("a suite started and never ended".to_owned());
        }
        if !check_totals {
            return Ok(());
        }
        let total = self.counts.total()?;
        if stopped
            && self.expected.is_some_and(|expected| {
                expected
                    .checked_sub(total)
                    .is_some_and(|missing| missing <= self.filtered_out)
            })
        {
            return Ok(());
        }
        if self.expected != Some(total) {
            return Err(format!(
                "a suite declared {:?} tests and closed with {total}",
                self.expected
            ));
        }
        Ok(())
    }
}
