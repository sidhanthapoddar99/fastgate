//! The help sections of `fastgate queue` and its subcommands.

use crate::frame::spec::{Doc, EnvVar, Example};

const HOME: EnvVar = EnvVar {
    name: fastgate_base::env::HOME_ENV,
    meaning: "the home folder, which holds this computer's fastgate.yaml and the peaks and output runs leave",
    default: Some(fastgate_store::DEFAULT_TEXT),
};

const RUNTIME: EnvVar = EnvVar {
    name: "XDG_RUNTIME_DIR",
    meaning: "runtime folder for an isolated test queue when FASTGATE_PRIVATE_QUEUE=1",
    default: None,
};

const PRIVATE: EnvVar = EnvVar {
    name: fastgate_base::env::PRIVATE_QUEUE_ENV,
    meaning: "in test builds, 1 puts an isolated queue under XDG_RUNTIME_DIR. An absolute path selects a test runtime directly. Release builds use the account home from the password database",
    default: None,
};

const LEASE: EnvVar = EnvVar {
    name: fastgate_base::env::LEASE_ENV,
    meaning: "set by fastgate in every process of a run: the run's ID, so a fastgate started inside the run takes no second share",
    default: None,
};

const HOME_ONLY: &[EnvVar] = &[HOME, RUNTIME, PRIVATE];

const RAM: EnvVar = EnvVar {
    name: fastgate_base::env::TMPFS_DIR_ENV,
    meaning: "on Linux, the folder in RAM for the temporary files and the live logs of a run",
    default: Some("/tmp, or /dev/shm where /tmp is on disk, and the logs go to the home"),
};

/// Every variable the queue reads, and those it sets in a run, so a run's own variables never draw
/// the unknown-variable warning.
pub(super) const ENV: &[EnvVar] = &[
    HOME,
    RUNTIME,
    PRIVATE,
    RAM,
    LEASE,
    EnvVar {
        name: fastgate_base::env::THREADS_ENV,
        meaning: "set by fastgate in a run: the threads its lease grants",
        default: None,
    },
    EnvVar {
        name: fastgate_base::env::MEMORY_ENV,
        meaning: "set by fastgate in a run: the memory its lease grants, in bytes",
        default: None,
    },
    EnvVar {
        name: fastgate_base::env::SLOTS_ENV,
        meaning: "set by fastgate in a run: the slots its lease holds, as name=count joined by commas",
        default: None,
    },
];

macro_rules! schema {
    ($file:literal) => {
        Some(include_str!(concat!(
            "../../../../../../schemas/commands/",
            $file
        )))
    };
}

pub(super) const QUEUE: Doc = Doc {
    path: "queue",
    examples: &[
        Example {
            run: "fastgate queue",
            does: "Show running and waiting commands and RAM cache use across projects",
        },
        Example {
            run: "fastgate queue --json",
            does: "The same as one JSON document",
        },
    ],
    failing: &[Example {
        run: "FASTGATE_HOME= fastgate queue",
        does: "Exit 2: FASTGATE_HOME is set but empty",
    }],
    related: &["queue why", "home status"],
    schema: schema!("queue.json"),
    env: Some(HOME_ONLY),
    ..Doc::EMPTY
};

pub(super) const WHY: Doc = Doc {
    path: "queue why",
    examples: &[
        Example {
            run: "fastgate queue why",
            does: "Say what each waiting run waits for, and behind which runs",
        },
        Example {
            run: "fastgate queue why --json",
            does: "The same as one JSON document",
        },
    ],
    failing: &[Example {
        run: "fastgate queue why 19c8f0a2b31-3039-0",
        does: "Exit 2: no run in the queue has this ID",
    }],
    related: &["queue"],
    schema: schema!("queue-why.json"),
    env: Some(HOME_ONLY),
    ..Doc::EMPTY
};

pub(super) const CANCEL: Doc = Doc {
    path: "queue cancel",
    examples: &[
        Example {
            run: "fastgate queue cancel --project harbor",
            does: "End every waiting and running run of the project harbor",
        },
        Example {
            run: "fastgate queue cancel --project harbor --json",
            does: "The same, as one JSON document",
        },
    ],
    failing: &[Example {
        run: "fastgate queue cancel 19c8f0a2b31-3039-0",
        does: "Exit 2: no run in the queue has this ID",
    }],
    related: &["queue", "queue why"],
    schema: schema!("queue-cancel.json"),
    env: Some(HOME_ONLY),
    ..Doc::EMPTY
};

pub(super) const EXEC: Doc = Doc {
    path: "queue exec",
    examples: &[
        Example {
            run: "fastgate queue exec --config .fastgate/fastgate.yaml --set reserve.cpu=25% --edit --estimate smoke-check --threads 1 --memory 512MiB -- true",
            does: "Run a short command and use its measured peak for future admission",
        },
        Example {
            run: "fastgate queue exec --edit --target smoke --run smoke-1 --threads 1-2 --memory 64MiB -- true",
            does: "Run an edit-loop smoke check ahead of suites, with one or two threads",
        },
        Example {
            run: "fastgate queue exec --no-wait --edit --threads 1 --memory 64MiB -- true",
            does: "Run it only if it fits now; otherwise exit 3 with its place in the queue",
        },
    ],
    failing: &[
        Example {
            run: "fastgate queue exec --edit --threads 1 --memory 64MiB -- false",
            does: "Exit 1: the command under the lease failed",
        },
        Example {
            run: "fastgate queue exec --threads 100000 --memory 64MiB -- true",
            does: "Exit 2: the run asks for more threads than fastgate may ever use",
        },
    ],
    related: &["queue", "queue why"],
    exit_codes: &[
        (0, "the command exited 0"),
        (1, "the command exited with another code"),
        (2, "bad usage or config, or an ask that can never fit"),
        (
            3,
            "it would wait and --no-wait was given, it was cancelled, or the command could not run to its end",
        ),
    ],
    schema: schema!("queue-exec.json"),
    env: Some(&[
        HOME,
        RUNTIME,
        PRIVATE,
        LEASE,
        super::super::load_args::CONFIG_VAR,
        super::super::load_args::CONFIG_DIR_VAR,
        super::super::load_args::CASE_LIMIT_VAR,
        super::super::load_args::LIMIT_VAR,
        super::super::load_args::GRAPH_VAR,
    ]),
};
