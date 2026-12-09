//! The Linux golden corpus: what each command prints today, byte for byte after one committed
//! normalizer masks run IDs, times, sizes measured live and the fixture's own paths. Each case
//! runs its commands in text and with `--json`, over the CLI fixture projects with fixed queue
//! capacity, and compares stdout, stderr and the exit code with `tests/golden/corpus/<case>.txt`.
//! A change to what Linux prints fails here first. `FASTGATE_WRITE_GOLDEN=1` writes the corpus
//! again after a deliberate change; review that diff line by line.

mod cases;
mod normalize;

use crate::common::Sample;
use std::path::Path;
use std::process::Output;

const WRITE: &str = "FASTGATE_WRITE_GOLDEN";

/// Every queue decision in the corpus uses the fixed 16-thread, 128 GiB fixture machine.
const FIXED: (&str, &str) = ("FG_TEST_FIXED_QUEUE_CAPACITY", "1");

/// One command of a case, as it ran.
struct Step {
    line: String,
    output: Output,
}

/// The commands of one case and the sample they ran in.
pub(super) struct Recorder<'a> {
    sample: &'a Sample,
    steps: Vec<Step>,
    host: bool,
}

impl<'a> Recorder<'a> {
    fn new(sample: &'a Sample) -> Self {
        Self {
            sample,
            steps: Vec::new(),
            host: false,
        }
    }

    /// Masks the host's own size, load, pressure and disks, which machine-wide documents print.
    fn host(&mut self) {
        self.host = true;
    }

    /// Runs `args` once as text and once with `--json`.
    fn both(&mut self, args: &[&str], env: &[(&str, &str)]) {
        self.text(args, env);
        let mut json = args.to_vec();
        json.push("--json");
        self.text(&json, env);
    }

    /// Runs `args` exactly as given.
    fn text(&mut self, args: &[&str], env: &[(&str, &str)]) {
        let mut all = vec![FIXED];
        all.extend_from_slice(env);
        let output = self.sample.run_env(args, &all);
        let shown: Vec<String> = env.iter().map(|(k, v)| format!("{k}={v} ")).collect();
        self.steps.push(Step {
            line: format!("{}fastgate {}", shown.concat(), args.join(" ")),
            output,
        });
    }

    /// Records the output of a command the case started itself.
    fn record(&mut self, line: &str, output: std::io::Result<Output>) {
        self.steps.push(Step {
            line: line.to_owned(),
            output: output.expect("the command ends"),
        });
    }

    fn render(&self) -> String {
        let masks = normalize::Masks::new(self.sample, self.host);
        let mut out = String::new();
        for step in &self.steps {
            out.push_str(&format!("$ {}\n", masks.apply(&step.line)));
            out.push_str(&format!("exit: {:?}\n", step.output.status.code()));
            for (name, bytes) in [
                ("stdout", &step.output.stdout),
                ("stderr", &step.output.stderr),
            ] {
                let text = String::from_utf8_lossy(bytes);
                out.push_str(&format!("--- {name}\n"));
                let masked = masks.apply(&text);
                out.push_str(&masked);
                if !masked.is_empty() && !masked.ends_with('\n') {
                    out.push_str("\n[no newline at end]\n");
                }
            }
            out.push('\n');
        }
        out
    }
}

/// The host facts that change what Linux prints: whether runs get systemd scopes, whether the
/// user manager delegates `io`, whether the kernel keeps memory pressure, and whether process-tree
/// write sampling works. Each combination has its own corpus folder, recorded on such a host.
fn facts() -> String {
    let scopes = if crate::common::guard_off() || !fastgate_queue::scope::available() {
        "plain"
    } else {
        "systemd"
    };
    let io = if fastgate_exec::isolation::systemd::scope::io_available() {
        "io"
    } else {
        "no-io"
    };
    let psi = match fastgate_queue::machine::pressure(
        Path::new(fastgate_queue::machine::MEMORY_PSI),
        "full",
    ) {
        Ok(Some(_)) => "psi",
        _ => "no-psi",
    };
    let writes = if fastgate_exec::process::writes::sampling_available() {
        "sampled"
    } else {
        "unsampled"
    };
    format!("{scopes}-{io}-{psi}-{writes}")
}

/// Compares the case's output with its committed file, or writes it under `FASTGATE_WRITE_GOLDEN`.
fn check(case: &str, recorder: &Recorder<'_>) {
    let now = recorder.render();
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/corpus")
        .join(facts())
        .join(format!("{case}.txt"));
    if std::env::var_os(WRITE).is_some() {
        std::fs::create_dir_all(path.parent().expect("corpus folder")).expect("corpus folder");
        std::fs::write(&path, &now).expect("writing the corpus");
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_else(|why| {
        panic!(
            "no golden output for `{case}` on a host with these facts ({}): {why}. Record it on \
             unchanged code with {WRITE}=1, then commit it",
            path.display()
        )
    });
    if committed != now {
        let first = committed
            .lines()
            .zip(now.lines())
            .position(|(a, b)| a != b)
            .unwrap_or(committed.lines().count().min(now.lines().count()));
        let show = |text: &str| -> String {
            let lines: Vec<&str> = text.lines().skip(first.saturating_sub(3)).take(8).collect();
            lines.join("\n")
        };
        panic!(
            "the golden output of `{case}` differs from {} at line {}.\ncommitted:\n{}\nnow:\n{}\n\
             run with {WRITE}=1 to write it again after a deliberate change",
            path.display(),
            first + 1,
            show(&committed),
            show(&now)
        );
    }
}
