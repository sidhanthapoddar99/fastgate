//! A case supervisor's outcome as one line of seven fields: the raw wait status, the wall in
//! nanoseconds, the timeout, leak and survivor bits, then the CPU in nanoseconds and the peak in
//! bytes, each `-` when unknown. What it left running follows as JSON, when it left something. A
//! one-shot supervisor leaves the outcome in a file; a long-lived one sends it on its control
//! socket.

use super::Left;
use std::io;
use std::path::Path;
use std::time::Duration;

/// The longest outcome line either side accepts: a command's every byte may take six in JSON.
pub(super) const LIMIT: u64 = 3400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Outcome {
    pub(super) cpu: Option<Duration>,
    pub(super) peak_bytes: Option<u64>,
    pub(super) raw_status: i32,
    pub(super) wall: Duration,
    pub(super) timed_out: bool,
    pub(super) leaked: bool,
    pub(super) left: Option<Left>,
    pub(super) survivors: bool,
}

impl Outcome {
    pub(super) fn line(&self) -> String {
        format!(
            "{} {} {} {} {} {} {}{}\n",
            self.raw_status,
            self.wall.as_nanos(),
            u8::from(self.timed_out),
            u8::from(self.leaked),
            u8::from(self.survivors),
            self.cpu
                .map_or("-".into(), |time| time.as_nanos().to_string()),
            self.peak_bytes
                .map_or("-".into(), |bytes| bytes.to_string()),
            self.left.as_ref().map_or(String::new(), |left| format!(
                " {}",
                serde_json::to_string(left).expect("plain fields serialize")
            )),
        )
    }

    pub(super) fn parse(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() as u64 > LIMIT {
            return Err(io::Error::other("the case receipt exceeds its size limit"));
        }
        let mut parts = std::str::from_utf8(bytes)
            .ok()
            .and_then(|text| text.strip_suffix('\n'))
            .filter(|text| !text.contains(['\r', '\n']))
            .map(|text| text.splitn(8, ' ').collect::<Vec<_>>())
            .unwrap_or_default();
        let left = (parts.len() == 8).then(|| parts.pop()).flatten();
        let [a, b, c, d, e, cpu, rss] = <[_; 7]>::try_from(parts)
            .map_err(|_| io::Error::other("invalid case supervisor report"))?;
        let bad = || io::Error::other("invalid case supervisor report field");
        let bit = |text| match text {
            "0" => Ok(false),
            "1" => Ok(true),
            _ => Err(bad()),
        };
        let quantity = |text: &str| match text {
            "-" => Ok(None),
            value => value.parse::<u64>().map(Some).map_err(|_| bad()),
        };
        Ok(Self {
            cpu: quantity(cpu)?.map(Duration::from_nanos),
            peak_bytes: quantity(rss)?,
            raw_status: a.parse().map_err(|_| bad())?,
            wall: Duration::from_nanos(b.parse().map_err(|_| bad())?),
            timed_out: bit(c)?,
            leaked: bit(d)?,
            left: left.map(serde_json::from_str).transpose()?,
            survivors: bit(e)?,
        })
    }
}

/// What a one-shot supervisor left: the case's outcome, or that the case gave none but every process
/// it started is shown gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Receipt {
    Outcome(Outcome),
    Retired,
}

/// The line of a receipt that holds no outcome.
const RETIRED: &[u8] = b"retired\n";

/// Reads and removes the receipt a one-shot supervisor left. One that holds no outcome is an error.
#[cfg(any(target_os = "macos", test))]
pub(super) fn read(path: &Path) -> io::Result<Outcome> {
    match receipt(path)? {
        Receipt::Outcome(outcome) => Ok(outcome),
        Receipt::Retired => Err(io::Error::other("the case supervisor gave no outcome")),
    }
}

/// Reads and removes the receipt a one-shot supervisor left.
pub(super) fn receipt(path: &Path) -> io::Result<Receipt> {
    use rustix::fs::{Mode, OFlags, open};
    use std::io::Read;
    let file = std::fs::File::from(open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("the case receipt is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    std::fs::remove_file(path)?;
    if bytes == RETIRED {
        return Ok(Receipt::Retired);
    }
    Outcome::parse(&bytes).map(Receipt::Outcome)
}

/// Leaves the receipt of a one-shot supervisor, in a file only its owner reads.
pub(super) fn write(path: &Path, outcome: &Outcome) -> io::Result<()> {
    leave(path, outcome.line().as_bytes())
}

/// Leaves the receipt of a supervisor whose case gave no outcome, once its processes are shown
/// gone.
#[cfg(target_os = "linux")]
pub(super) fn write_retired(path: &Path) -> io::Result<()> {
    leave(path, RETIRED)
}

fn leave(path: &Path, line: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outcome_line_reads_back_whole() {
        let outcome = Outcome {
            cpu: Some(Duration::from_nanos(1_234_000)),
            peak_bytes: None,
            raw_status: 256,
            wall: Duration::from_nanos(987_654),
            timed_out: false,
            leaked: true,
            left: None,
            survivors: false,
        };
        assert_eq!(outcome.line(), "256 987654 0 1 0 1234000 -\n");
        assert_eq!(Outcome::parse(outcome.line().as_bytes()).unwrap(), outcome);
        // The longest command there is, of bytes that JSON spells longest.
        let left = Left {
            stopped: true,
            case: None,
            waited_ms: u64::MAX,
            command: Some("\u{1}".repeat(512)),
        };
        let left = Outcome {
            left: Some(left),
            ..outcome.clone()
        };
        assert_eq!(Outcome::parse(left.line().as_bytes()).unwrap(), left);
        assert!(Outcome::parse(b"256 987654 0 1 0 1234000 -").is_err());
        assert!(Outcome::parse(b"256 987654 2 1 0 - -\n").is_err());
    }
}
