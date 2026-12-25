//! The Linux golden corpus: what each command prints today, byte for byte after one committed
//! normalizer masks run IDs, times, sizes measured live and the fixture's own paths. Each case
//! runs its commands in text and with `--json`, over the CLI fixture projects with fixed queue
//! capacity, and compares stdout, stderr and the exit code with `tests/golden/corpus/<case>.txt`.
//! A change to what Linux prints fails here first. `FASTGATE_WRITE_GOLDEN=1` writes the corpus
//! again after a deliberate change; review that diff line by line.

mod cases;
mod normalize;

use crate::common::io_host::IoHost;
use crate::common::{FIXED_QUEUE as FIXED, Sample};
use std::path::Path;
use std::process::Output;

const WRITE: &str = "FASTGATE_WRITE_GOLDEN";

/// Pins golden commands to the compiled default run-graph mode, regardless of
/// `FG_TEST_RUN_GRAPH`, so golden output stays invariant until the default itself changes.
pub(super) fn default_run_graph() -> (&'static str, &'static str) {
    use fastgate_workspace::config::keys::global::RunGraph;
    let mode = match RunGraph::default() {
        RunGraph::Off => "off",
        RunGraph::Beside => "beside",
        RunGraph::Decide => "decide",
    };
    ("FG_TEST_RUN_GRAPH", mode)
}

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
    io: Option<IoHost>,
}

impl<'a> Recorder<'a> {
    fn new(sample: &'a Sample) -> Self {
        Self {
            sample,
            steps: Vec::new(),
            host: false,
            io: None,
        }
    }

    /// Masks the host's own size, load, pressure and disks, which machine-wide documents print.
    fn host(&mut self) {
        self.host = true;
    }

    /// Lets every later command read `io` in place of this computer's write counter.
    fn on(&mut self, io: IoHost) {
        self.io = Some(io);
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
        let mut all = vec![FIXED, default_run_graph()];
        all.extend(self.io.as_ref().map(IoHost::env));
        all.extend_from_slice(env);
        let output = crate::common::fixture::run_example(self.sample, args, &all);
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
/// kernel keeps memory pressure, and whether process-tree write sampling works. Whether the user
/// manager delegates `io` is none of them, because a person turns that on: a case that prints it
/// brings its own [`IoHost`], and the normalizer masks which counter a run's writes came
/// from. Each combination has its own corpus folder, recorded on such a host.
/// Where a user manager runs, `doctor` also prints whether it delegates `cpu` and whether its
/// memory controller can turn swap off; a host where either is not so, or cannot be read, adds
/// that to its folder's name, so it never compares against a host where both hold.
fn facts() -> String {
    format!("{}{}", base_facts(), held_facts())
}

/// The suffix for what a user manager does not hold: empty where there is no manager, because
/// `doctor` then declares no systemd backend, or where the manager holds both.
fn held_facts() -> String {
    use fastgate_exec::isolation::systemd::scope::{cpu_state, swap_state};
    if !fastgate_queue::scope::available() {
        return String::new();
    }
    let fact = |state: Result<bool, String>, name: &str| match state {
        Ok(true) => String::new(),
        Ok(false) => format!("-no-{name}"),
        Err(_) => format!("-{name}-unread"),
    };
    fact(cpu_state(), "cpu") + &fact(swap_state(), "swap")
}

fn base_facts() -> String {
    let scopes = if crate::common::guard_off() || !fastgate_queue::scope::available() {
        "plain"
    } else {
        "systemd"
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
    format!("{scopes}-{psi}-{writes}")
}

/// Compares the case's output with its committed file, or writes it under `FASTGATE_WRITE_GOLDEN`.
fn check(case: &str, recorder: &Recorder<'_>) {
    compare(case, &recorder.render());
}

fn compare(case: &str, now: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/corpus")
        .join(facts())
        .join(format!("{case}.txt"));
    if std::env::var_os(WRITE).is_some() {
        std::fs::create_dir_all(path.parent().expect("corpus folder")).expect("corpus folder");
        std::fs::write(&path, now).expect("writing the corpus");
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
            show(now)
        );
    }
}
