//! Checkpoint each settled rung on the private worker stream before the next starts.

use super::{
    report::{REPORT_LIMIT, Report, Row, Status},
    supervisor::io_fault,
};
use crate::frame::{emit::Bounded, spec::Failure};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
};

const RUNG: &[u8] = b"rung ";

#[derive(Serialize, Deserialize)]
struct Checkpoint<R> {
    lease: String,
    index: usize,
    row: R,
}

pub(super) fn checkpoint(report: &Report, index: usize) -> Result<(), Failure> {
    let mut frame = Bounded::new(REPORT_LIMIT);
    frame.write_all(RUNG).map_err(io_fault)?;
    serde_json::to_writer(
        &mut frame,
        &Checkpoint {
            lease: report
                .lease
                .clone()
                .expect("only the verified worker writes checkpoints"),
            index,
            row: &report.rungs[index],
        },
    )
    .map_err(io_fault)?;
    frame.write_all(b"\n").map_err(io_fault)?;
    io::stdout()
        .lock()
        .write_all(frame.finish().map_err(io_fault)?.as_bytes())
        .map_err(io_fault)
}

pub(super) struct Captured {
    bytes: Vec<u8>,
    checkpoints: usize,
}

impl Captured {
    pub(super) fn read(mut file: File) -> Result<Self, Failure> {
        file.rewind().map_err(io_fault)?;
        let mut bytes = Vec::new();
        // One copy in the checkpoints and another in the final report.
        let limit = 2 * REPORT_LIMIT + 4096;
        file.take((limit + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(io_fault)?;
        if bytes.len() > limit {
            return Err(io_fault("the gate worker report exceeded its limit"));
        }
        let checkpoints = bytes
            .split_inclusive(|byte| *byte == b'\n')
            .take_while(|line| line.starts_with(RUNG) && line.ends_with(b"\n"))
            .map(<[u8]>::len)
            .sum();
        Ok(Self { bytes, checkpoints })
    }

    pub(super) fn final_report(&self) -> Result<Report, Failure> {
        serde_json::from_slice(&self.bytes[self.checkpoints..]).map_err(io_fault)
    }

    pub(super) fn recover(&self, report: &mut Report) {
        for (index, line) in self.bytes[..self.checkpoints]
            .split_inclusive(|byte| *byte == b'\n')
            .enumerate()
        {
            let Ok(checkpoint) = serde_json::from_slice::<Checkpoint<Row>>(&line[RUNG.len()..])
            else {
                break;
            };
            if index >= report.rungs.len()
                || checkpoint.index != index
                || report.lease.as_deref() != Some(checkpoint.lease.as_str())
                || checkpoint.row.status == Status::NotRun
            {
                break;
            }
            let stop = checkpoint.row.status.stops();
            report.rungs[index] = checkpoint.row;
            if stop {
                break;
            }
        }
    }
}
