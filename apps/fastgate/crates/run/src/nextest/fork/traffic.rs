//! Report optional Rust trace traffic without carrying raw lines into scheduler receipts.

use fastgate_observe::TraceTraffic;
use std::io::Write;

pub(super) fn producer(value: Option<TraceTraffic>, accepted: bool) {
    let result = if accepted { "clean" } else { "refused" };
    let Some(value) = value else {
        let _ = writeln!(
            std::io::stderr().lock(),
            "Rust trace cargo-producer trace={result} eof=false bytes=unknown"
        );
        return;
    };
    let speed = bytes_per_cpu_second(value.consumed, value.parse_cpu_ns);
    let _ = writeln!(
        std::io::stderr().lock(),
        "Rust trace cargo-producer trace={result} eof={} bytes={} parsed_bytes={} \
         parse_wall_ns={} parse_cpu_ns={} drain_wall_ns={} parsed_bytes_per_cpu_second={speed}",
        value.eof,
        value.bytes,
        value.consumed,
        value.parse_wall_ns,
        value.parse_cpu_ns,
        value.drain_wall_ns,
    );
}

#[derive(Default)]
pub(super) struct Cases {
    traces: u64,
    complete: u64,
    clean: u64,
    eof_bytes: u64,
    parsed: u64,
    wall_ns: u64,
    cpu_ns: u64,
    drain_ns: u64,
}

impl Cases {
    pub(super) fn observe(&mut self, value: Option<TraceTraffic>, accepted: bool) {
        self.traces += 1;
        self.clean += u64::from(accepted);
        if let Some(value) = value {
            if value.eof && value.bytes > 0 {
                self.complete += 1;
                self.eof_bytes = self.eof_bytes.saturating_add(value.bytes);
            }
            self.parsed = self.parsed.saturating_add(value.consumed);
            self.wall_ns = self.wall_ns.saturating_add(value.parse_wall_ns);
            self.cpu_ns = self.cpu_ns.saturating_add(value.parse_cpu_ns);
            self.drain_ns = self.drain_ns.saturating_add(value.drain_wall_ns);
        }
    }

    pub(super) fn report(&self) {
        let refused = self.traces - self.clean;
        let incomplete = self.traces - self.complete;
        let mean = self
            .eof_bytes
            .checked_div(self.complete)
            .unwrap_or_default();
        let speed = bytes_per_cpu_second(self.parsed, self.cpu_ns);
        let _ = writeln!(
            std::io::stderr().lock(),
            "Rust trace cases traces={} clean={} refused={refused} eof={} incomplete={incomplete} \
             eof_total_bytes={} eof_mean_bytes={mean} parsed_bytes={} parse_wall_ns={} \
             parse_cpu_ns={} drain_wall_ns={} parsed_bytes_per_cpu_second={speed}",
            self.traces,
            self.clean,
            self.complete,
            self.eof_bytes,
            self.parsed,
            self.wall_ns,
            self.cpu_ns,
            self.drain_ns,
        );
    }
}

fn bytes_per_cpu_second(parsed: u64, cpu_ns: u64) -> u128 {
    (u128::from(parsed) * 1_000_000_000)
        .checked_div(u128::from(cpu_ns))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aborted_cases_do_not_enter_the_complete_mean_or_total() {
        let mut cases = Cases::default();
        let receipt = |bytes, consumed, eof| TraceTraffic {
            bytes,
            eof,
            consumed,
            parse_wall_ns: 10,
            parse_cpu_ns: 4,
            drain_wall_ns: 2,
        };
        cases.observe(Some(receipt(100, 100, true)), true);
        cases.observe(Some(receipt(200, 50, true)), false);
        cases.observe(Some(receipt(400, 20, false)), false);
        cases.observe(None, false);
        cases.observe(Some(receipt(0, 0, true)), false);
        assert_eq!((cases.traces, cases.clean, cases.complete), (5, 1, 2));
        assert_eq!(cases.eof_bytes, 300);
        assert_eq!((cases.parsed, cases.wall_ns, cases.cpu_ns), (170, 40, 16));
    }
}
