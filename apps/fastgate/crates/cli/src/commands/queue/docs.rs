//! The help sections of `fastgate queue` and its subcommands.

use crate::frame::spec::{Doc, EnvVar, Example};

const HOME: EnvVar = EnvVar {
    name: fastgate_home::HOME_ENV,
    meaning: "the home folder, which holds the global fastgate.toml and the peaks and output runs leave",
    default: Some(fastgate_home::DEFAULT_TEXT),
};

const RUNTIME: EnvVar = EnvVar {
    name: "XDG_RUNTIME_DIR",
    meaning: "runtime folder for an isolated test queue when FASTGATE_PRIVATE_QUEUE=1",
    default: None,
};

const PRIVATE: EnvVar = EnvVar {
    name: fastgate_queue::PRIVATE_QUEUE_ENV,
    meaning: "in test builds, 1 puts an isolated queue under XDG_RUNTIME_DIR. An absolute path selects a test runtime directly. Release builds use the account home from the password database",
    default: None,
};

const LEASE: EnvVar = EnvVar {
    name: fastgate_queue::LEASE_ENV,
    meaning: "set by fastgate in every process of a run: the run's ID, so a fastgate started inside the run takes no second share",
    default: None,
};

const HOME_ONLY: &[EnvVar] = &[HOME, RUNTIME, PRIVATE];

/// Every variable the queue reads, and those it sets in a run, so a run's own variables never draw
/// the unknown-variable warning.
pub const ENV: &[EnvVar] = &[
    HOME,
    RUNTIME,
    PRIVATE,
    LEASE,
    EnvVar {
        name: fastgate_queue::THREADS_ENV,
        meaning: "set by fastgate in a run: the threads its lease grants",
        default: None,
    },
    EnvVar {
        name: fastgate_queue::MEMORY_ENV,
        meaning: "set by fastgate in a run: the memory its lease grants, in bytes",
        default: None,
    },
    EnvVar {
        name: fastgate_queue::SLOTS_ENV,
        meaning: "set by fastgate in a run: the slots its lease holds, as name=count joined by commas",
        default: None,
    },
];

macro_rules! schema {
    ($file:literal) => {
        Some(include_str!(concat!(
            "../../../../../schemas/commands/",
            $file
        )))
    };
}

pub const QUEUE: Doc = Doc {
    path: "queue",
    examples: &[
        Example {
            run: "fastgate queue",
            does: "Show what runs and what waits on this machine, in every project",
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

pub const WHY: Doc = Doc {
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

pub const HOLD: Doc = Doc {
    path: "queue hold",
    examples: &[
        Example {
            run: "fastgate queue hold --project studio",
            does: "Keep every run of the project studio from starting until it is released",
        },
        Example {
            run: "fastgate queue hold --project studio --json",
            does: "The same, as one JSON document",
        },
    ],
    failing: &[Example {
        run: "fastgate queue hold 19c8f0a2b31-3039-0",
        does: "Exit 2: no run in the queue has this ID",
    }],
    related: &["queue", "queue why"],
    schema: schema!("queue-hold.json"),
    env: Some(HOME_ONLY),
    ..Doc::EMPTY
};

pub const RELEASE: Doc = Doc {
    path: "queue release",
    examples: &[
        Example {
            run: "fastgate queue release --project studio",
            does: "Let the project's held runs start again",
        },
        Example {
            run: "fastgate queue release --project studio --json",
            does: "The same, as one JSON document",
        },
    ],
    failing: &[Example {
        run: "fastgate queue release 19c8f0a2b31-3039-0",
        does: "Exit 2: no run in the queue has this ID",
    }],
    related: &["queue", "queue why"],
    schema: schema!("queue-release.json"),
    env: Some(HOME_ONLY),
    ..Doc::EMPTY
};

pub const CANCEL: Doc = Doc {
    path: "queue cancel",
    examples: &[
        Example {
            run: "fastgate queue cancel --project studio",
            does: "End every waiting and running run of the project studio",
        },
        Example {
            run: "fastgate queue cancel --project studio --json",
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

pub const EXEC: Doc = Doc {
    path: "queue exec",
    examples: &[
        Example {
            run: "fastgate queue exec --config fastgate.toml --edit --estimate smoke-check --estimate-mode managed --threads 1 --memory 512MiB -- true",
            does: "Run a short command in the edit lane and learn its measured peak",
        },
        Example {
            run: "fastgate queue exec --edit --landing --target smoke --run smoke-1 --threads 1-2 --memory 64MiB -- true",
            does: "Run a landing gate's smoke target ahead of other runs, with one or two threads",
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
        super::super::load_args::TIER_VAR,
        super::super::load_args::BUDGET_VAR,
    ]),
    wrapper: false,
};
