use super::*;
use fastgate_exec::capabilities::Readings;
use fastgate_exec::isolation::fake::Profile;

/// A Linux host whose user manager can make units when `manager` is true, with `io` not
/// delegated and the write counter readable.
fn linux(manager: bool) -> Declared {
    Declared::linux(Readings {
        manager: Ok(manager),
        io: Ok(false),
        cpu: Ok(true),
        swap: Ok(true),
        write_sampling: true,
    })
}

fn kept() -> HostSignals {
    HostSignals {
        pressure: Signal::Read {
            basis: "/proc/pressure/memory",
        },
        load: Signal::Read {
            basis: "/proc/loadavg",
        },
    }
}

const ROWS: [&str; 17] = [
    "memory-cap",
    "memory-soft",
    "swap-off",
    "cpu-weight",
    "write-cap",
    "polite-stop",
    "kill",
    "escape",
    "owner-death",
    "retirement",
    "parallel",
    "peak",
    "cpu-time",
    "writes",
    "cap-evidence",
    "pressure",
    "load",
];

/// The block's JSON, one row per line: `name | level | basis | effect`, with `-` for no basis,
/// after checking that the document has exactly the backend and its rows, each with exactly
/// these four fields.
fn json_rows(block: &Block) -> Vec<String> {
    let doc = serde_json::to_value(block).expect("the block serializes");
    let keys: Vec<&String> = doc.as_object().expect("an object").keys().collect();
    assert_eq!(keys, ["backend", "rows"]);
    let mut rows = vec![format!(
        "backend {}",
        doc["backend"].as_str().expect("a name")
    )];
    for row in doc["rows"].as_array().expect("rows") {
        let keys: Vec<&String> = row.as_object().expect("a row").keys().collect();
        assert_eq!(keys, ["name", "level", "basis", "effect"]);
        rows.push(format!(
            "{} | {} | {} | {}",
            row["name"].as_str().expect("a name"),
            row["level"].as_str().expect("a level"),
            row["basis"].as_str().unwrap_or("-"),
            row["effect"].as_str().expect("an effect"),
        ));
    }
    rows
}

/// The Linux blocks `doctor` shows, word for word, in text and in JSON, for a host whose user
/// manager makes units and one where runs live in process groups.
#[test]
fn the_linux_isolation_blocks_keep_their_pinned_words() {
    let systemd = Block::of(&linux(true), &kept());
    assert_eq!(
        systemd.text(),
        "Isolation: systemd
  memory-cap: kernel (the run slice's memory.max) · a run over its cap is reclaimed, then killed by the kernel
  memory-soft: kernel (the run slice's memory.high) · the gate's work is slowed by reclaim before its cap acts
  swap-off: kernel (the run slice's memory.swap.max) · a run cannot swap
  cpu-weight: kernel (the run slice's cpu.weight) · an edit run gets more CPU than a suite run when the machine is busy
  write-cap: policed (the launcher reads the tree's write counter) · a run past its write cap is stopped
  polite-stop: available · a cancel asks the tree to end before it kills it
  kill: unit · a hard stop ends every process in the unit
  escape: broker-only (the slice's cgroup) · only work handed to a service outside the unit can outlive a cancel
  owner-death: sweep · the next admission ends the tree once its launcher is proved dead
  retirement: kernel · the kernel shows the unit empty
  parallel: yes · targets run side by side, each in its own unit
  peak: exact (charged pages) · the memory peak: measured
  cpu-time: exact · the CPU time: measured
  writes: lower-bound (the per-tree write counter) · the bytes written: at least the number shown
  cap-evidence: kernel-events · the kernel counts the processes it killed at the cap
  pressure: read (/proc/pressure/memory) · the queue starts nothing while memory pressure is high
  load: read (/proc/loadavg) · a report says when the machine was over-full
"
    );
    assert_eq!(
        json_rows(&systemd),
        [
            "backend systemd",
            "memory-cap | kernel | the run slice's memory.max | a run over its cap is reclaimed, then killed by the kernel",
            "memory-soft | kernel | the run slice's memory.high | the gate's work is slowed by reclaim before its cap acts",
            "swap-off | kernel | the run slice's memory.swap.max | a run cannot swap",
            "cpu-weight | kernel | the run slice's cpu.weight | an edit run gets more CPU than a suite run when the machine is busy",
            "write-cap | policed | the launcher reads the tree's write counter | a run past its write cap is stopped",
            "polite-stop | available | - | a cancel asks the tree to end before it kills it",
            "kill | unit | - | a hard stop ends every process in the unit",
            "escape | broker-only | the slice's cgroup | only work handed to a service outside the unit can outlive a cancel",
            "owner-death | sweep | - | the next admission ends the tree once its launcher is proved dead",
            "retirement | kernel | - | the kernel shows the unit empty",
            "parallel | yes | - | targets run side by side, each in its own unit",
            "peak | exact | charged pages | the memory peak: measured",
            "cpu-time | exact | - | the CPU time: measured",
            "writes | lower-bound | the per-tree write counter | the bytes written: at least the number shown",
            "cap-evidence | kernel-events | - | the kernel counts the processes it killed at the cap",
            "pressure | read | /proc/pressure/memory | the queue starts nothing while memory pressure is high",
            "load | read | /proc/loadavg | a report says when the machine was over-full",
        ]
    );
    let group = Block::of(&linux(false), &kept());
    assert_eq!(
        json_rows(&group),
        [
            "backend group",
            "memory-cap | absent | - | a run's memory is not limited",
            "memory-soft | absent | - | nothing slows the gate's work before its memory limit acts",
            "swap-off | absent | - | a run can swap",
            "cpu-weight | absent | - | every run competes for CPU alike",
            "write-cap | policed | the launcher reads the tree's write counter | a run past its write cap is stopped",
            "polite-stop | available | - | a cancel asks the tree to end before it kills it",
            "kill | tracked | - | a hard stop ends every member fastgate has seen",
            "escape | setsid-possible | the process group, under a subreaper | a process that leaves its group before it is seen can outlive a cancel",
            "owner-death | sweep | - | the next admission ends the tree once its launcher is proved dead",
            "retirement | observed | - | fastgate shows the unit empty once every member it saw is gone",
            "parallel | no | - | targets run one at a time",
            "peak | absent | - | the memory peak: not measured",
            "cpu-time | absent | - | the CPU time: not measured",
            "writes | lower-bound | the per-tree write counter | the bytes written: at least the number shown",
            "cap-evidence | absent | - | fastgate cannot tell whether a memory limit acted",
            "pressure | read | /proc/pressure/memory | the queue starts nothing while memory pressure is high",
            "load | read | /proc/loadavg | a report says when the machine was over-full",
        ]
    );
    // The text says exactly what the JSON says, row for row.
    for block in [&systemd, &group] {
        let text: Vec<String> = block.text().lines().skip(1).map(str::to_owned).collect();
        let json: Vec<String> = json_rows(block)
            .iter()
            .skip(1)
            .map(|row| {
                let [name, level, basis, effect] = row.splitn(4, " | ").collect::<Vec<_>>()[..]
                else {
                    panic!("a row: {row}");
                };
                let basis = if basis == "-" {
                    String::new()
                } else {
                    format!(" ({basis})")
                };
                format!("  {name}: {level}{basis} · {effect}")
            })
            .collect();
        assert_eq!(text, json);
    }
}

/// A probe that failed shows as unknown with its reason, never as the best level.
#[test]
fn an_unread_probe_or_signal_shows_as_unknown() {
    let declared = Declared::linux(Readings {
        manager: Err("the socket could not be checked".into()),
        io: Err("cgroup.controllers could not be read".into()),
        cpu: Err("cgroup.controllers could not be read".into()),
        swap: Err("memory.swap.max could not be read".into()),
        write_sampling: false,
    });
    let signals = HostSignals {
        pressure: Signal::Unread("/proc/pressure/memory could not be read".into()),
        load: Signal::Absent,
    };
    let rows = json_rows(&Block::of(&declared, &signals));
    for (name, why) in [
        ("memory-cap", "the socket could not be checked"),
        ("write-cap", "process-tree write sampling is unavailable"),
        ("writes", "process-tree write sampling is unavailable"),
        ("pressure", "/proc/pressure/memory could not be read"),
    ] {
        let row = rows
            .iter()
            .find(|row| row.starts_with(&format!("{name} |")))
            .expect("the row");
        assert_eq!(
            row,
            &format!("{name} | unknown | - | it could not be read: {why}")
        );
    }
    assert!(rows.contains(
        &"load | absent | - | a report cannot say whether the machine was over-full".to_owned()
    ));
}

/// Every profile's block lists every declared row and both host signals, at the level the
/// profile declares, and the macOS block never calls its policed budget a cap or a kernel level.
#[test]
fn every_profile_lists_every_declared_row() {
    for profile in Profile::ALL {
        let declared = profile.declared();
        let block = Block::of(&declared, &kept());
        let names: Vec<&str> = block.rows.iter().map(|row| row.name).collect();
        assert_eq!(names, ROWS, "{profile:?}");
        assert_eq!(block.backend, declared.backend.name());
        let memory = &block.rows[0];
        let level = match declared.memory_cap {
            Probed::Known(Enforcement::Kernel) => "kernel",
            Probed::Known(Enforcement::Policed { .. }) => "policed",
            Probed::Known(Enforcement::Absent) => "absent",
            Probed::Unread(_) => "unknown",
        };
        assert_eq!(memory.level, level, "{profile:?}");
        if profile == Profile::Macos {
            let text = format!(
                "{} {}",
                block.text(),
                serde_json::to_string(&block).expect("json")
            );
            assert!(!text.contains("capped"), "{text}");
            assert!(
                !text.contains("memory-cap: kernel")
                    && !text.contains(r#""name":"memory-cap","level":"kernel""#),
                "{text}"
            );
            assert!(
                memory.effect.contains("killed by fastgate"),
                "{}",
                memory.effect
            );
        }
    }
}

/// The host signals a host of `profile` reads: Linux reads pressure and load from `/proc`,
/// macOS reads only its load average, and Windows reads neither.
fn signals_of(profile: Profile) -> HostSignals {
    match profile {
        Profile::LinuxSystemd | Profile::LinuxGroup => kept(),
        Profile::Macos => HostSignals {
            pressure: Signal::Absent,
            load: Signal::Shown {
                basis: "the kernel's load average",
            },
        },
        Profile::Windows => HostSignals {
            pressure: Signal::Absent,
            load: Signal::Absent,
        },
    }
}

/// Every profile's block passes the committed `doctor` schema's `isolation` object, and the
/// Windows and macOS blocks are kept in the second golden set.
#[test]
fn every_profile_block_passes_the_schema_and_the_others_keep_their_golden_words() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../schemas/commands/doctor.json");
    let schema: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("the doctor schema"))
            .expect("JSON");
    let isolation = jsonschema::validator_for(&schema["allOf"][1]["properties"]["isolation"])
        .expect("a valid schema");
    for declared in [linux(true), linux(false)] {
        let doc = serde_json::to_value(Block::of(&declared, &kept())).expect("json");
        assert!(isolation.is_valid(&doc), "{doc}");
    }
    for profile in Profile::ALL {
        let block = Block::of(&profile.declared(), &signals_of(profile));
        let doc = serde_json::to_value(&block).expect("json");
        let errors: Vec<String> = isolation.iter_errors(&doc).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{profile:?}: {errors:?}");
        if matches!(profile, Profile::Windows | Profile::Macos) {
            let now = format!(
                "--- text ---\n{}--- json ---\n{}\n",
                block.text(),
                serde_json::to_string_pretty(&doc).expect("json")
            );
            crate::runview::limits::tests::golden(profile, "doctor.txt", &now);
        }
    }
}

/// A systemd host whose manager cannot turn swap off makes no run slice, so doctor says that a
/// guarded run is refused there, never that a run can swap. Where the manager can, the row is
/// unchanged.
#[test]
fn a_systemd_host_without_swap_control_says_its_runs_are_refused_not_that_they_swap() {
    let declared = |swap: Result<bool, String>| {
        Declared::linux(Readings {
            manager: Ok(true),
            io: Ok(false),
            cpu: Ok(true),
            swap,
            write_sampling: true,
        })
    };
    let row = |swap| {
        json_rows(&Block::of(&declared(swap), &kept()))
            .into_iter()
            .find(|row| row.starts_with("swap-off |"))
            .expect("the swap row")
    };
    assert_eq!(
        row(Ok(false)),
        "swap-off | absent | - | a guarded run is refused, because its slice cannot turn swap \
         off; a run with the guard off starts only where swap is already off"
    );
    assert_eq!(
        row(Ok(true)),
        "swap-off | kernel | the run slice's memory.swap.max | a run cannot swap"
    );
}
