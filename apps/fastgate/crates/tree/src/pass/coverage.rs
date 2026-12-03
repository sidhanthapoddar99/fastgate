//! The coverage relation C: for each checker, its effective mode and its rung, the source labels
//! the checker said it checked. Evidence is positive, from the checker's own statement; a file
//! that was only read is a question, not coverage. Every label in C must have been read, so X
//! binds its bytes. A hit returns the stored C and nothing more.

use crate::frame::{Reader, check_text, in_order, writer};
use crate::{Ask, Digest, Error, Label, MAX_LABELS, Result, Root, Shape};
use std::collections::{BTreeMap, BTreeSet};

const MAX_TEXT: usize = 255;

/// A checker, its effective mode and its rung. A mode that changes what a check means is its own
/// mode, so a type-check-only run can never stand in for a lint.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Check {
    checker: String,
    mode: String,
    rung: String,
}

impl Check {
    pub fn new(checker: &str, mode: &str, rung: &str) -> Result<Self> {
        check_text(checker, MAX_TEXT, "checker")?;
        check_text(mode, MAX_TEXT, "checker mode")?;
        check_text(rung, MAX_TEXT, "rung")?;
        Ok(Self {
            checker: checker.into(),
            mode: mode.into(),
            rung: rung.into(),
        })
    }

    pub fn checker(&self) -> &str {
        &self.checker
    }

    pub fn mode(&self) -> &str {
        &self.mode
    }

    pub fn rung(&self) -> &str {
        &self.rung
    }
}

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Coverage {
    rows: BTreeMap<Check, BTreeSet<Label>>,
    count: usize,
}

impl Coverage {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that `check` checked `label`.
    pub fn cover(&mut self, check: &Check, label: Label) -> Result<()> {
        if self.rows.entry(check.clone()).or_default().insert(label) {
            self.count += 1;
        }
        if self.count > MAX_LABELS {
            return Err(Error::TooManyLabels);
        }
        Ok(())
    }

    pub fn rows(&self) -> impl Iterator<Item = (&Check, &BTreeSet<Label>)> {
        self.rows.iter()
    }

    pub fn labels(&self, check: &Check) -> Option<&BTreeSet<Label>> {
        self.rows.get(check)
    }

    /// Requires every label to be a question the run read, so its bytes are in X.
    pub fn check(&self, shape: &Shape) -> Result<()> {
        for label in self.rows.values().flatten() {
            let read = shape
                .find(label)
                .is_some_and(|id| shape.ask(id).contains(Ask::READ));
            if !read {
                return Err(Error::NotRead(label.to_string()));
            }
        }
        Ok(())
    }

    /// The digest that names this relation in the store.
    pub fn digest(&self) -> Digest {
        Digest::of(&self.encode())
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = writer(b"coverage");
        w.count(self.rows.len());
        for (check, labels) in &self.rows {
            w.field(check.checker.as_bytes())
                .field(check.mode.as_bytes());
            w.field(check.rung.as_bytes()).count(labels.len());
            for label in labels {
                w.field(label.root().class().as_bytes())
                    .field(&label.path());
            }
        }
        w.bytes()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        r.tag(b"coverage")?;
        let mut coverage = Self::new();
        for _ in 0..r.count(4 * 8 + 3)? {
            let check = Check::new(
                &r.text(MAX_TEXT, "checker")?,
                &r.text(MAX_TEXT, "checker mode")?,
                &r.text(MAX_TEXT, "rung")?,
            )?;
            if let Some((last, _)) = coverage.rows.last_key_value() {
                in_order(last, &check, "coverage rows")?;
            }
            let labels = decode_labels(&mut r, &mut coverage.count)?;
            coverage.rows.insert(check, labels);
        }
        r.finish()?;
        Ok(coverage)
    }
}

fn decode_labels(r: &mut Reader, count: &mut usize) -> Result<BTreeSet<Label>> {
    let n = r.count(2 * 8 + 4)?;
    if n == 0 {
        return Err(Error::NonCanonical("a coverage row with no labels"));
    }
    let mut labels = BTreeSet::new();
    for _ in 0..n {
        let root = Root::parse(r.field()?)?;
        let label = Label::new(root, r.field()?)?;
        if let Some(last) = labels.last() {
            in_order(last, &label, "coverage labels")?;
        }
        labels.insert(label);
        *count += 1;
        if *count > MAX_LABELS {
            return Err(Error::TooManyLabels);
        }
    }
    Ok(labels)
}
