//! One description for the queue command and the live view.
use super::{Holder, Kind, MemoryWait};
use fastgate_base::format::{bytes, duration};

impl MemoryWait {
    fn split(&self, n: u64) -> String {
        if self.services == 0 {
            return bytes(n);
        }
        format!(
            "{} ({} runner + {} services)",
            bytes(n),
            bytes(n.saturating_sub(self.services)),
            bytes(self.services)
        )
    }

    /// Both the terminal details and the command show the same figures.
    pub fn lines(&self) -> Vec<String> {
        let label = if self.minimum == self.preferred {
            "Minimum and preferred"
        } else {
            "Minimum"
        };
        let mut lines = vec![format!(
            "{label} {} · {}",
            self.split(self.minimum),
            self.limit
        )];
        if self.preferred != self.minimum {
            lines.push(format!("Preferred {}", self.split(self.preferred)));
        }
        if let Some(each) = self.per_thread {
            lines.push(format!("Starting estimate {} per thread", bytes(each)));
        }
        let what = if self.budget {
            "Reserved"
        } else {
            "Still promised"
        };
        lines.push(format!(
            "{what} {} · reusable {}",
            bytes(self.total()),
            bytes(self.reusable)
        ));
        if !self.budget {
            let extra = self.minimum.saturating_sub(self.reusable);
            let short = extra
                .saturating_add(self.floor)
                .saturating_add(self.total())
                .saturating_sub(self.available);
            lines.push(format!(
                "{} available · {} floor · {} extra to start",
                bytes(self.available),
                bytes(self.floor),
                bytes(extra)
            ));
            if short > 0 {
                lines.push(format!("Even the minimum is {} short", bytes(short)));
            }
        }
        if self.holders.iter().any(|h| h.promised > 0) {
            lines.push("Holder · promised / used / counted · how long".into());
        }
        lines.extend(self.holders.iter().map(Holder::line));
        lines.into_iter().flat_map(wrap).collect()
    }
}

impl Holder {
    fn line(&self) -> String {
        let used = self.used.map(bytes).unwrap_or_else(|| "unknown".into());
        let kind = match self.kind {
            Kind::Outside => return format!("{} {} · end unknown", self.name, used),
            Kind::Run => "Run",
            Kind::Build => "Build",
            Kind::Service => "Service",
            Kind::Offered => "Next",
        };
        let end = if self.kind == Kind::Service {
            "stays on".into()
        } else {
            self.left_ms.map_or_else(
                || "end unknown".into(),
                |n| format!("~{} left", duration(n)),
            )
        };
        let reuse = if self.reusable == 0 {
            String::new()
        } else if self.reusable == self.promised {
            " · reusable".into()
        } else {
            format!(" · {} reusable", bytes(self.reusable))
        };
        format!(
            "{kind} {} · {} / {used} / {} · {end}{reuse}",
            self.name,
            bytes(self.promised),
            bytes(self.counted)
        )
    }
}

fn wrap(line: String) -> Vec<String> {
    if line.chars().count() <= 80 {
        return vec![line];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in line.split_whitespace() {
        if !current.is_empty() && current.chars().count() + word.chars().count() >= 80 {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    lines.push(current);
    lines
}
