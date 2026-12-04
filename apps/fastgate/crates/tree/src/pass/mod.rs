//! What a pass carries: the pass record, its lane and its coverage relation.

mod coverage;
mod lane;

pub use coverage::{Check, Coverage};
pub use lane::{Lane, Reasons};

use crate::frame::{Reader, check_text, writer};
use crate::{Digest, Error, FORMAT, Result, pass_digest};

const MAX_RUN: usize = 256;
const MAX_VERSION: usize = 4096;

/// The judge's counts: cases passed and skipped for a test target, files and files checked for a
/// checker. A field a unit kind does not use is 0.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Counts {
    pub passed: u64,
    pub skipped: u64,
    pub files: u64,
    pub checked: u64,
}

/// One passing run, stored under its strong key. The store authenticates the entire record and
/// checks that the home's HMAC of [`PassRecord::pass_digest`] equals `key`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PassRecord {
    /// K.
    pub key: Digest,
    /// W.
    pub weak: Digest,
    /// Q's root: the shape the run asked.
    pub shape: Digest,
    /// X.
    pub answers: Digest,
    /// The digest of C, the coverage relation.
    pub coverage: Digest,
    pub counts: Counts,
    pub lane: Lane,
    /// The run that made the pass.
    pub run: String,
    /// Unix time in milliseconds.
    pub started_ms: u64,
    pub finished_ms: u64,
    /// The tool's version text, when the unit has a tool.
    pub version: Option<String>,
    /// The digest of the producing checkout's identity. Legacy records have no producer.
    pub producer_checkout: Option<Digest>,
    /// The full script exec environment measured by the producer. The script recipe binds its
    /// verified Cargo launch inputs and output tuple, so readers can recover this attestation.
    pub script_environment: Option<Digest>,
}

impl PassRecord {
    /// H("pass", format, W, X), the digest K is the HMAC of.
    pub fn pass_digest(&self) -> Digest {
        pass_digest(&self.weak, &self.answers)
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.check()?;
        let mut w = writer(b"pass-record");
        w.u32(FORMAT).digest(&self.key).digest(&self.weak);
        w.digest(&self.shape)
            .digest(&self.answers)
            .digest(&self.coverage);
        let c = self.counts;
        w.u64(c.passed).u64(c.skipped).u64(c.files).u64(c.checked);
        self.lane.encode(&mut w);
        w.field(self.run.as_bytes());
        w.u64(self.started_ms).u64(self.finished_ms);
        w.field(self.version.as_deref().unwrap_or_default().as_bytes());
        if let Some(producer) = &self.producer_checkout {
            w.digest(producer);
        }
        if let Some(environment) = &self.script_environment {
            w.field(b"cargo-script-environment").digest(environment);
        }
        Ok(w.bytes())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        r.tag(b"pass-record")?;
        if r.u32("format")? != FORMAT {
            return Err(Error::BadField("format"));
        }
        let record = Self {
            key: r.digest("key")?,
            weak: r.digest("weak key")?,
            shape: r.digest("shape")?,
            answers: r.digest("answers")?,
            coverage: r.digest("coverage")?,
            counts: Counts {
                passed: r.u64("passed")?,
                skipped: r.u64("skipped")?,
                files: r.u64("files")?,
                checked: r.u64("checked")?,
            },
            lane: Lane::decode(&mut r)?,
            run: r.text(MAX_RUN, "run")?,
            started_ms: r.u64("start")?,
            finished_ms: r.u64("finish")?,
            version: version(r.field()?)?,
            producer_checkout: producer_checkout(&mut r)?,
            script_environment: script_environment(&mut r)?,
        };
        r.finish()?;
        record.check()?;
        Ok(record)
    }

    fn check(&self) -> Result<()> {
        check_text(&self.run, MAX_RUN, "run")?;
        if let Some(version) = &self.version {
            check_text(version, MAX_VERSION, "version text")?;
        }
        if self.finished_ms < self.started_ms {
            return Err(Error::BadField("finish before start"));
        }
        if self.script_environment.is_some() && self.producer_checkout.is_none() {
            return Err(Error::BadField(
                "script execution without a producer checkout",
            ));
        }
        Ok(())
    }
}

fn script_environment(reader: &mut Reader<'_>) -> Result<Option<Digest>> {
    if reader.is_empty() {
        return Ok(None);
    }
    reader
        .tag(b"cargo-script-environment")
        .map_err(|_| Error::TrailingBytes)?;
    reader.digest("script environment").map(Some)
}

fn producer_checkout(reader: &mut Reader<'_>) -> Result<Option<Digest>> {
    if reader.is_empty() {
        return Ok(None);
    }
    reader
        .digest("producer checkout")
        .map(Some)
        .map_err(|_| Error::TrailingBytes)
}

fn version(bytes: &[u8]) -> Result<Option<String>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error::BadText("version text"))?;
    check_text(text, MAX_VERSION, "version text")?;
    Ok(Some(text.to_owned()))
}
