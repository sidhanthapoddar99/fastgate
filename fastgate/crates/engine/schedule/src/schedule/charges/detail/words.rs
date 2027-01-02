//! The command has room for a table. Now shows one line per holder.
use super::{Holder, Kind, MemoryWait};
use fastgate_base::format::{bytes, duration};

fn size(n: u64) -> String {
    bytes(n).replace(".0 MiB", " MiB").replace(".0 KiB", " KiB")
}

fn row(label: &str, n: u64, why: &str) -> String {
    format!("  {label:<15}{:>9}   {why}", size(n))
        .trim_end()
        .to_owned()
}

impl MemoryWait {
    fn needs(&self, label: &str, total: u64, tests: u64) -> String {
        let split = if self.services == 0 {
            String::new()
        } else {
            format!(
                "{} for its tests, {} for its services",
                size(tests),
                size(self.services)
            )
        };
        row(label, total, &split)
    }

    fn limit_text(&self) -> &str {
        match self.limit.as_str() {
            "fixed request" => "its size is fixed by the project",
            "earlier runs needed this much" => "earlier runs of it needed this much",
            "one job and its required resources" => "one test and its services need this much",
            "no smaller runner size is known" => "fastgate cannot tell if one test fits in less",
            "75% of the request" => "fastgate needs at least 75% of the request",
            other => other,
        }
    }

    /// A budget wait has a different free amount from the host reading.
    pub fn sentence(&self, budget_free: Option<u64>) -> String {
        let free = budget_free.unwrap_or_else(|| {
            self.available
                .saturating_sub(self.floor.saturating_add(self.total()))
        });
        let extra = self.minimum.saturating_sub(self.reusable);
        let short = if self.budget {
            extra.saturating_sub(free)
        } else {
            extra
                .saturating_add(self.floor)
                .saturating_add(self.total())
                .saturating_sub(self.available)
        };
        if short == 0 {
            "It can start at its next check.".into()
        } else {
            format!("It is {} short.", size(short))
        }
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![self.needs("Needs at least", self.minimum, self.minimum_runner)];
        if self.preferred != self.minimum {
            lines.push(self.needs("Would like", self.preferred, self.preferred_runner));
        }
        if !self.budget {
            lines.push(row(
                "Free now",
                self.available,
                &format!("{} of it always stays free", size(self.floor)),
            ));
        }
        if self.reusable > 0 {
            lines.push(row(
                "Can use itself",
                self.reusable,
                "its services hold this already",
            ));
        }
        lines.push(format!("  {:<27}{}", "Why not less", self.limit_text()));
        if !self.holders.is_empty() {
            lines.push(String::new());
            let column = if self.budget {
                "COUNTED IN FULL"
            } else {
                "NOT YET USED"
            };
            lines.push(table(
                "WHO HOLDS MEMORY",
                "PROMISED",
                "IN USE",
                column,
                "HOW LONG",
            ));
            for h in &self.holders {
                h.rows(&mut lines);
            }
            lines.push(table("together", "", "", &size(self.total()), ""));
        }
        lines
    }

    pub fn panel(&self, free: Option<u64>) -> Vec<String> {
        let mut lines = vec![
            format!("Needs {}", size(self.minimum)),
            format!("Free now {}", size(free.unwrap_or(self.available))),
        ];
        lines.extend(self.holders.iter().map(Holder::brief));
        lines.push(format!("Why not less  {}", self.limit_text()));
        lines
    }
}

fn table(name: &str, promise: &str, used: &str, left: &str, end: &str) -> String {
    format!("  {name:<16}{promise:>10}{used:>10}{left:>15}  {end}")
        .trim_end()
        .into()
}

impl Holder {
    fn label(&self) -> String {
        let kind = match self.kind {
            Kind::Outside => return "other programs".into(),
            Kind::Run => "run",
            Kind::Build => "build",
            Kind::Service => "service",
            Kind::Offered => "next",
        };
        format!("{kind} {}", self.name)
    }

    fn used_text(&self) -> String {
        self.used.map(size).unwrap_or_else(|| "unknown".into())
    }

    fn rows(&self, lines: &mut Vec<String>) {
        let mut name = self.label();
        let used = self.used_text();
        if self.kind == Kind::Outside {
            lines.push(table(&name, "", &used, "", "fastgate can't see which"));
            return;
        }
        if name.chars().count() > 16 {
            lines.push(format!("  {name}"));
            name.clear();
        }
        let mut end = if self.kind == Kind::Service {
            "stays on".into()
        } else {
            self.left_ms.map_or_else(
                || "unknown".into(),
                |ms| format!("about {} left", duration(ms)),
            )
        };
        if self.reusable == self.promised {
            end.push_str(", usable here");
        }
        lines.push(table(
            &name,
            &size(self.promised),
            &used,
            &size(self.counted),
            &end,
        ));
        if self.reusable > 0 && self.reusable < self.promised {
            lines.push(format!("    {} usable here", size(self.reusable)));
        }
    }

    fn brief(&self) -> String {
        if self.kind == Kind::Outside {
            return format!("other programs  {} in use", self.used_text());
        }
        let usable = if self.reusable > 0 {
            ", usable here"
        } else {
            ""
        };
        format!(
            "{}  {}, {} in use{usable}",
            self.label(),
            size(self.promised),
            self.used_text()
        )
    }
}
