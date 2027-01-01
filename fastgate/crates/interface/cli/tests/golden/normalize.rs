//! The one normalizer of the golden corpus. It masks only what changes between two runs of the
//! same code on the same or another Linux machine: the fixture's own paths and names, run IDs,
//! clocks, durations, sizes and shares measured live, process IDs, Git object names, the product
//! version and the facts of the host. Everything else, every word, key, field order, exit code
//! and stable value, stays as the command printed it.

use crate::common::Sample;
use fastgate_workspace::config::OLDEST_CONFIG;
use regex::{Captures, Regex};
use std::path::PathBuf;
use std::sync::OnceLock;

/// JSON keys whose value is measured live or names one run, never a decision of the code.
const LIVE_KEYS: &[&str] = &[
    "elapsed_ms",
    "time_ms",
    "finish_ms",
    "started_ms",
    "at_ms",
    "read_at_ms",
    "wall_ms",
    "waiting_ms",
    "idle_ms",
    "in_run_queue_ms",
    "queued_ms",
    "running_ms",
    "waited_ms",
    "memory_now",
    "cpu_threads",
    // What runs use of the threads and the memory they are allowed.
    "busy",
    "used",
    "in_use",
    "last_ms",
    "previous_ms",
    "p50_ms",
    "p95_ms",
    "median_run_ms",
    "load_max",
    // Whether the host's load or pressure crossed the over-full line while the run lasted.
    "over_full",
    "effective_width",
    "threads_used",
    // A run gives threads back as its targets end.
    "threads_allowed",
    "least",
    "most",
    "thread_ms",
    "waiting_share",
    "pid",
    "millis",
    "duration_ms",
    "run_ms",
    "tmpdir_peak_bytes",
    "scratch_peak_bytes",
    "shmem_peak_bytes",
    "peak_bytes",
    "cpu_ms",
    "cpu_wall_ms",
    "commit",
    "short_id",
    "boot_id",
    // Where a command's time went, and the day it ended on.
    "stages",
    "poll_wakeups",
    // How often systemd is asked depends on when a unit ends, so on how busy the machine is.
    "child_processes",
    // A file written a moment ago is read again, because its time cannot be trusted yet.
    "files_hashed",
    "whole_ms",
    "ready_ms",
    "tested_ms",
    "finished_ms",
    "start_ms",
    "end_ms",
    "full_ms",
    // How long the runs of a day took, as counts per bucket of time.
    "whole",
    "full",
    "day",
];

/// Keys that describe the host itself: its size, load, pressure, disks and name. Only the
/// machine-wide documents print them. The queue's `budget` object is left as printed, because
/// the fixed fixture machine pins its threads, memory, reserve and floor.
pub(super) const HOST_KEYS: &[&str] = &[
    "host",
    "system",
    // The local clock's offsets from UTC.
    "offsets",
    "threads",
    "busy_threads",
    "load1",
    "memory",
    "memory_total",
    "memory_available",
    "swap_total",
    "swap_free",
    "cpu_some10",
    "memory_some10",
    "memory_full10",
    "io_some10",
    "io_full10",
    "reserve_threads",
    "reserve_memory",
    "floor",
    "fastgate_cpu",
    "fastgate_memory",
    "filesystem_device",
    "total",
    "available",
    "free",
    "allocated_bytes",
];

fn keyed(keys: &[&str]) -> Regex {
    let keys = keys.join("|");
    Regex::new(&format!(
        r#""({keys})": ?(-?[0-9]+(\.[0-9]+)?([eE][-+]?[0-9]+)?|true|false|"[^"]*"|\[[^\]]*\])"#
    ))
    .expect("a valid key mask")
}

fn text_masks() -> &'static [(Regex, &'static str)] {
    static ALL: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    ALL.get_or_init(|| {
        [
            // What set the end of a run, which it says once that took 5 seconds.
            (r"(?m)^.* set the end of the run\n", ""),
            (
                r"(?s),\n *\x22end_set_by\x22: \{(?:[^{}]|\{[^{}]*\})*\}",
                "",
            ),
            // A project's hex name that holds no letter, which looks like a number on its own.
            (r"<project-name>-[0-9]{12}\b", "<project-name>-<hex>"),
            // What a run gains or gives back while it goes, which depends on the target that ends first.
            (
                r"(?s),\n *\{\n *\x22kind\x22: \x22changed\x22,(?:[^{}]|\{[^{}]*\})*\}",
                "",
            ),
            // A target's average memory, which one that ends within a sample does not have.
            (r"\n *\x22average_bytes\x22: (null|[0-9]+),", ""),
            // What a target waited for others, which only the run knows.
            (r"\n *\x22others_wait_ms\x22: [0-9]+,", ""),
            // The second hex part of a project's log folder, when it holds no letter.
            (r"<project-name>-<hex>-[0-9]{12}\b", "<project-name>-<hex>-<hex>"),
            // Run IDs: a millisecond clock and a process ID.
            (r"\b1[0-9]{12}-[0-9]+\b", "<run>"),
            // Millisecond clocks on their own.
            (r"\b1[0-9]{12}\b", "<ms>"),
            // Durations measured live, as the formatters print them, alone or in pairs such as
            // `1m 5s`: a run's wall time and estimate, a wait, a command's time and a run's age.
            // A duration the code sets, such as a grace, a timeout or a default, stays as printed.
            (
                r"(· |about |waiting |waited |in |for |started )[0-9]+(\.[0-9]+)?(ms|µs|s|m|h)\b( [0-9]+(\.[0-9]+)?(ms|s)\b)?",
                "$1<dur>",
            ),
            // Who started a run: the agent, the person or the script that runs these tests.
            (r"\x22started_by\x22: \{[^}]*\}", "\"started_by\": \"<starter>\""),
            (r"\bstarted by [A-Za-z][A-Za-z -]*", "started by <starter>"),
            // The gate's run and lease IDs: a hex clock, a hex process ID of one to eight digits,
            // and a sequence.
            (r"\b[0-9a-f]{11}-[0-9a-f]{1,8}-[0-9]+\b", "<gate-run>"),
            // The numbers of a result's work and evidence, when one holds no letter.
            (
                r"(\x22(work|evidence)\x22: ?)\x22[0-9]{16}\x22",
                "$1\"<hex>\"",
            ),
            // The short ID of a run, also one that holds no letter.
            (r"\bID [0-9a-f]{12}\b", "ID <hex>"),
            // Seconds a rung took, as the gate prints them.
            (r"\([0-9]+\.[0-9]{3} s\)", "(<secs> s)"),
            // Milliseconds a native check took, as its summary line prints them.
            (r"\b[0-9]+ ms\b", "<n> ms"),
            // Memory a live run uses or used at its peak.
            (
                r"\b(using|peak) [0-9]+(\.[0-9]+)? [KMGT]?i?B\b",
                "$1 <bytes>",
            ),
            (
                r"\b[0-9]+(\.[0-9]+)? [KMGT]?i?B in use\b",
                "<bytes> in use",
            ),
            (r"\b[0-9]+% used\b", "<share>% used"),
            // systemd unit names, which carry a hash of the run's process and clock.
            (r"\b[A-Za-z0-9_-]+\.(slice|scope)\b", "<unit>.$1"),
            // The threads that a run was allowed, which it gives back as its targets end, and its idle
            // share in its verdict line. The most it could get is the fixed machine's.
            (
                r"\bthreads(:?) [0-9]+( to [0-9]+)? of ([0-9]+)\b",
                "threads$1 <allowed> of $3",
            ),
            (r"\bidle [0-9]+%", "idle <share>%"),
            // How the guard proved there is no swap, which only the host decides: a machine with no
            // swap, or the swap limit of the cgroup the run sits in.
            (
                r"no swap: (the machine has no swap \(SwapTotal 0 kB\)|/[^ \x22\\]+ reads 0)",
                "no swap: <host swap proof>",
            ),
            // Which counter gave a run's written bytes, which only the host decides: its cgroup's,
            // or the one of its process tree.
            (
                r"(\x22write_source\x22: |\x22bytes\x22: [0-9]+,\n *\x22source\x22: )\x22(io\.stat|getrusage|proc/self/io)\x22",
                "$1<host counter>",
            ),
            // How a write cap is held, which follows from that counter.
            (
                r"\x22write_cap\x22: \x22(enforced|sampled)\x22",
                "\"write_cap\": <held by the host counter>",
            ),
            // Free space of the host's disks.
            (
                r"[0-9]+(\.[0-9]+)? [KMGT]?i?B free of [0-9]+(\.[0-9]+)? [KMGT]?i?B",
                "<free> free of <size>",
            ),
        ]
        .into_iter()
        .map(|(pattern, mask)| (Regex::new(pattern).expect("a valid mask"), mask))
        .collect()
    })
}

/// Git object names, digests and the 12-digit hex names of projects, but never a decimal number.
fn hex() -> &'static Regex {
    static HEX: OnceLock<Regex> = OnceLock::new();
    HEX.get_or_init(|| {
        Regex::new(r"\b[0-9a-f]{12}([0-9a-f]{4}|[0-9a-f]{28,52})?\b").expect("a valid mask")
    })
}

pub(super) struct Masks {
    literals: Vec<(String, String)>,
    keys: Regex,
}

impl Masks {
    pub(super) fn new(sample: &Sample, host: bool) -> Self {
        let mut literals: Vec<(String, String)> = [
            (sample.dir.path().to_path_buf(), "<project>"),
            (sample.home.path().to_path_buf(), "<home>"),
            (sample.views.path().to_path_buf(), "<views>"),
            (PathBuf::from(env!("CARGO_TARGET_TMPDIR")), "<target-tmp>"),
            (PathBuf::from(env!("CARGO_BIN_EXE_fastgate")), "<fastgate>"),
            (std::env::temp_dir(), "<tmp>"),
        ]
        .into_iter()
        .flat_map(|(path, name)| {
            let real = path.canonicalize().unwrap_or_else(|_| path.clone());
            [
                (path.to_string_lossy().into_owned(), name.to_owned()),
                (real.to_string_lossy().into_owned(), name.to_owned()),
            ]
        })
        .filter(|(path, _)| path.len() > 1)
        .collect();
        // The project ID starts with the fixture folder's random name without its leading dot, as
        // typed and lowercased.
        if let Some(name) = sample.dir.path().file_name() {
            let name = name.to_string_lossy().trim_start_matches('.').to_owned();
            literals.push((name.to_lowercase(), "<project-name>".into()));
            literals.push((name, "<project-name>".into()));
        }
        literals.push((crate::common::product_version(), "<version>".into()));
        let uid = std::os::unix::fs::MetadataExt::uid(
            &std::fs::metadata("/proc/self").expect("this process"),
        );
        literals.push((format!("user@{uid}."), "user@<uid>.".into()));
        literals.push((format!("user-{uid}."), "user-<uid>.".into()));
        // The longest first, so a folder inside another keeps its own name.
        literals.sort_by_key(|(literal, _)| std::cmp::Reverse(literal.len()));
        literals.dedup();
        let mut keys = LIVE_KEYS.to_vec();
        if host {
            keys.extend_from_slice(HOST_KEYS);
        }
        Self {
            literals,
            keys: keyed(&keys),
        }
    }

    /// Masks the live keys everywhere but inside the fixed machine's `budget` objects.
    fn mask_keys(&self, text: &str) -> String {
        static BUDGET: OnceLock<Regex> = OnceLock::new();
        let budget = BUDGET
            .get_or_init(|| Regex::new(r#""budget": \{[^{}]*\}"#).expect("a valid budget span"));
        let mask = |part: &str| {
            self.keys
                .replace_all(part, |c: &Captures<'_>| format!("\"{}\": <live>", &c[1]))
                .into_owned()
        };
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for kept in budget.find_iter(text) {
            out.push_str(&mask(&text[at..kept.start()]));
            out.push_str(kept.as_str());
            at = kept.end();
        }
        out.push_str(&mask(&text[at..]));
        out
    }

    pub(super) fn apply(&self, text: &str) -> String {
        let mut out = with_oldest_kept(text, |text| {
            let mut out = text.to_owned();
            for (literal, name) in &self.literals {
                out = out.replace(literal.as_str(), name);
            }
            out
        });
        out = self.mask_keys(&out);
        out = hex()
            .replace_all(&out, |c: &Captures<'_>| {
                let found = &c[0];
                if found.bytes().all(|b| b.is_ascii_digit()) {
                    found.to_owned()
                } else {
                    "<hex>".to_owned()
                }
            })
            .into_owned();
        for (re, mask) in text_masks() {
            out = re.replace_all(&out, *mask).into_owned();
        }
        out
    }
}

/// The oldest config a build reads is a constant of its code, not its version, so it stays as
/// printed even when it equals the running version, which `mask` hides.
fn with_oldest_kept(text: &str, mask: impl FnOnce(&str) -> String) -> String {
    let kept = [
        format!("\"reads_from\": \"{OLDEST_CONFIG}\""),
        format!("reads configs from {OLDEST_CONFIG} on"),
    ];
    let held = |at: usize| format!("\u{0}kept-{at}\u{0}");
    let mut out = text.to_owned();
    for (at, printed) in kept.iter().enumerate() {
        out = out.replace(printed.as_str(), &held(at));
    }
    let mut out = mask(&out);
    for (at, printed) in kept.iter().enumerate() {
        out = out.replace(&held(at), printed);
    }
    out
}

#[test]
fn the_oldest_config_read_stays_when_it_equals_the_running_version() {
    let oldest = OLDEST_CONFIG;
    let printed = format!(
        "\"running\": \"{oldest}\",\n\"reads_from\": \"{oldest}\"\nthis is fastgate {oldest}, \
         which reads configs from {oldest} on"
    );
    let masked = with_oldest_kept(&printed, |text| text.replace(oldest, "<version>"));
    assert_eq!(
        masked,
        format!(
            "\"running\": \"<version>\",\n\"reads_from\": \"{oldest}\"\nthis is fastgate \
             <version>, which reads configs from {oldest} on"
        )
    );
}

#[cfg(test)]
fn masked(text: &str) -> String {
    text_masks()
        .iter()
        .fold(text.to_owned(), |text, (re, mask)| {
            re.replace_all(&text, *mask).into_owned()
        })
}

#[test]
fn a_hex_name_without_a_letter_is_masked() {
    assert_eq!(
        masked("<project-name>-790371414696"),
        "<project-name>-<hex>"
    );
}

/// A run gives threads back as its targets end, so how few it had at last is its own timing.
#[test]
fn the_threads_of_a_run_are_masked_but_not_the_most_it_could_get() {
    for (said, masks) in [
        (
            "1ms · threads 12 of 12, 8% used",
            "1ms · threads <allowed> of 12, <share>% used",
        ),
        ("threads: 1 to 12 of 12", "threads: <allowed> of 12"),
        ("busy unknown, 71% used", "busy unknown, <share>% used"),
        ("32.0 MiB in use", "<bytes> in use"),
    ] {
        assert_eq!(masked(said), masks);
    }
}

/// Two targets that end at the same moment give nothing back in between.
#[test]
fn what_a_run_held_is_masked_from_its_start_on() {
    let entry = |kind: &str, saw: &str| {
        format!(
            "\n    {{\n      \"kind\": \"{kind}\",\n      \"threads\": 2,\n      \"queue_saw\": {saw}\n    }}"
        )
    };
    let started = entry("started", "{\n        \"granted\": 0.0\n      }");
    let changed = [
        entry("changed", "null"),
        entry("changed", "{\n        \"busy\": 1.0\n      }"),
    ];
    let widths = |entries: &[&str]| {
        format!(
            "\"widths\": {{\n  \"entries\": [{}\n  ]\n}}",
            entries.join(",")
        )
    };
    let all = widths(&[&started, &changed[0], &changed[1]]);
    assert_eq!(masked(&all), widths(&[&started]));
}

/// A gate's run ID carries its process ID in hex, which has fewer than four digits once process
/// IDs wrap below 4096.
#[test]
fn a_gate_run_id_is_masked_whatever_its_process_id() {
    for id in [
        "1a27a68dd9c-423-0",
        "1a27a68dd9c-7-3",
        "1a27a68dd9c-3fffff-12",
    ] {
        assert_eq!(
            masked(&format!("\"lease\": \"{id}\"")),
            "\"lease\": \"<gate-run>\"",
            "{id}"
        );
    }
}

/// One of some two thousand of them holds no letter, and looks like a number on its own.
#[test]
fn the_numbers_of_a_result_are_masked_without_a_letter_too() {
    for field in ["work", "evidence"] {
        let line = |number: &str| format!("\"{field}\": \"{number}\"");
        for number in ["4906136297850318", "1906136297850318"] {
            assert_eq!(masked(&line(number)), line("<hex>"));
        }
    }
}

/// A project's log folder is its name and two 12-digit hex parts, and either part can hold no
/// letter.
#[test]
fn a_project_log_folder_is_masked_whichever_hex_part_holds_no_letter() {
    for folder in [
        "<project-name>-<hex>-915182539293",
        "<project-name>-790371414696-<hex>",
        "<project-name>-790371414696-915182539293",
    ] {
        assert_eq!(
            masked(&format!("logs/{folder}/logs/<run>/run.log")),
            "logs/<project-name>-<hex>-<hex>/logs/<run>/run.log",
            "{folder}"
        );
    }
}
