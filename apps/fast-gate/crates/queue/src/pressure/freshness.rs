use super::{Sample, cadence::OVERVIEW_MS, sample::Checkpoint, trend::PERIOD_MS};
use serde::{Deserialize, Serialize};

const RECORDER_STALE_MS: u64 = 3 * PERIOD_MS;
const SAMPLE_STALE_MS: u64 = 2 * OVERVIEW_MS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Freshness {
    pub stale: bool,
    pub newest_sample_age_ms: Option<u64>,
    pub recorder_age_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_write_error: Option<WriteFailure>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteFailure {
    pub file: String,
    pub tick_ms: u64,
    pub cause: String,
}

impl WriteFailure {
    pub(super) fn new(file: &str, tick_ms: u64, error: &std::io::Error) -> Self {
        Self {
            file: file.into(),
            tick_ms,
            // Keep the checkpoint within its bounded read size.
            cause: error.to_string().chars().take(80).collect(),
        }
    }
}

pub(super) fn measure(
    samples: &[Sample],
    checkpoint: Option<Checkpoint>,
    boot: &str,
    now: u64,
) -> Freshness {
    let newest_sample_age_ms = samples
        .iter()
        .filter(|row| row.boot == boot)
        .filter_map(|row| now.checked_sub(row.tick_ms))
        .min();
    let recorder = checkpoint.filter(|c| c.boot == boot && c.tick_ms <= now);
    let recorder_age_ms = recorder.as_ref().map(|c| now - c.tick_ms);
    Freshness {
        stale: newest_sample_age_ms.is_none_or(|age| age > SAMPLE_STALE_MS)
            || recorder_age_ms.is_some_and(|age| age > RECORDER_STALE_MS),
        newest_sample_age_ms,
        recorder_age_ms,
        last_write_error: recorder
            .and_then(|c| c.last_write_error)
            .filter(|failure| failure.tick_ms <= now),
    }
}
