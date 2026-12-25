//! Codes no fastgate raises any more. `fastgate explain` still answers for each one, so an old log
//! stays readable, and its id is never given to another problem, because a reader of that log would
//! be misled. A retired code keeps its exit class and title; its long form says it is retired and what
//! it meant before.

use crate::Code;
use crate::ExitClass::{CouldNotRun, Failed, Usage};

/// The long form of a retired code.
macro_rules! meant {
    ($before:literal) => {
        concat!(
            "Retired. fastgate no longer reports this code, and its id is never given to another \
             problem. Before it retired it meant this:\n\n",
            $before
        )
    };
}

/// Every retired code.
pub(super) fn all() -> impl Iterator<Item = &'static Code> {
    OF_THE_OLD_FORM.iter().chain(OTHERS)
}

/// Codes of which the title says all that a reader of an old log can still use.
macro_rules! of_the_old_form {
    ($($id:literal $exit:ident $title:literal)*) => {
        &[$(Code {
            id: $id,
            exit: $exit,
            title: $title,
            explain: meant!(
                "Only a config in the form of fastgate 0.8 could cause it: `fastgate.toml` and \
                 what stood beside it, or the command that turned those files into the YAML files \
                 of `.fastgate/`. fastgate 0.9.0 is the last version that reads the old form."
            ),
            next: Some("fastgate explain FG2057"),
        }),*]
    };
}

const OF_THE_OLD_FORM: &[Code] = of_the_old_form! {
    "FG2003" Usage "a config file is not valid TOML"
    "FG2004" Usage "fastgate.extra.json is not valid JSON"
    "FG2015" Usage "a rule needs exactly one of `owner` and `ignore`"
    "FG2016" Usage "a group needs exactly one of `reaches` and `selects`"
    "FG2017" Usage "an include is not valid"
    "FG2019" Usage "a key is set in two project files"
    "FG2021" Usage "an include glob matches no file"
    "FG2025" Usage "an include glob did not enter a linked folder"
    "FG2028" Usage "a project file chooses the machine settings folder"
    "FG2031" Usage "one config file was used in more than one layer"
    "FG2032" Usage "this config key does nothing any more"
    "FG2033" Failed "this config key is an old one"
    "FG2034" Usage "a config key is set under both its old and new names in one file"
    "FG2050" Usage "the config brings back files that fastgate ignores by default"
    "FG2053" Usage "a boundary's file does not fit"
    "FG2065" Usage "ignored files keep the tests of CMake from keeping passes of their own"
    "FG2066" Failed "config files of fastgate 0.8 are still there"
    "FG2067" Usage "fastgate config migrate changed nothing"
    "FG4002" Usage "a name refers to no target or group"
    "FG4003" Usage "a name is both a target and a group, or is reserved"
    "FG4004" Usage "a `covered-by` entry is not a target that can cover this one"
    "FG4006" Usage "a `selects` list names a group with work in it"
    "FG4011" Usage "a rule matches tracked files but never wins"
    "FG4012" Usage "a tracked file matches no rule"
    "FG4013" Usage "an owner reaches no target a change can select"
    "FG4015" Usage "a `data-readers` entry names a file, a package or a test that is not there"
    "FG4016" Usage "a file or a program that `reads` names is not there"
    "FG4021" CouldNotRun "an owner exception kept a check unit out of the plan"
    "FG6003" Usage "a heavy-tier target sets no budget"
    "FG6043" Usage "the project driver selects its own test inputs"
    "FG6044" Usage "extra Bun arguments can change the selected test files"
    "FG9009" Usage "a check unit is shaped so selection could take it for a test, or a test target follows one"
    "FG9021" Usage "a check unit did not run for a file of its own boundary"
};

const OTHERS: &[Code] = &[
    Code {
        id: "FG1014",
        exit: CouldNotRun,
        title: "the owned build cache could not be checked",
        explain: meant!(
            "Sweeping an owned build cache needs an intact cache and machine queue. The cause names \
what could not be verified. Inspect the cache or wait for its writers to retire, then run the \
command again."
        ),
        next: Some("fastgate doctor"),
    },
    Code {
        id: "FG4005",
        exit: Usage,
        title: "two targets' `owns` match one path",
        explain: meant!(
            "Two targets claimed the same path through `owns`. Project boundaries now allow overlap. \
An edit selects every applicable boundary."
        ),
        next: Some("fastgate help selection"),
    },
    Code {
        id: "FG6028",
        exit: CouldNotRun,
        title: "the run took no share of the machine",
        explain: meant!(
            "No machine queue is wired in yet, so the run reserved nothing and sized its width from \
the machine's own thread count. Other runs on the machine may slow it. This is a warning; it never \
changes the exit code."
        ),
        next: Some("fastgate home status"),
    },
    Code {
        id: "FG6040",
        exit: CouldNotRun,
        title: "shared C and C++ compiles: ccache was fetched, or is missing",
        explain: meant!(
            "The worktrees of a project shared compiled C and C++ files through ccache, which fastgate \
fetched once into `tools/ccache` in its home. When that failed, the target was compiled without it \
and its result stayed the same. fastgate now keeps compiled files in a store of its own and \
fetches nothing."
        ),
        next: Some("fastgate help config-files"),
    },
    Code {
        id: "FG6046",
        exit: Failed,
        title: "a file changed between a run's recipes and its targets",
        explain: meant!(
            "A step that several targets shared read or made a file, or may have, and then \
somebody changed the file before the targets that needed the step started. Their results might \
not fit the files, so no pass was stored for them. A recipe took the place of such a step: it \
names what it reads, and what it made is kept for the files that it was made from."
        ),
        next: Some("fastgate run"),
    },
    Code {
        id: "FG7023",
        exit: CouldNotRun,
        title: "the servers of a pytest suite's workers do not fit in the run",
        explain: meant!(
            "A pytest suite whose workers each had a server of their own needed all of its \
smallest set at once, before its first case started: two servers with their memory, or the \
`min` of its resource file's `copies`. That was more memory than the run could ever have, so \
nothing was started. A run gives no worker a server of its own any more. Its checks share one \
running service, which can make a fresh copy for each test."
        ),
        next: Some("fastgate queue"),
    },
    Code {
        id: "FG8009",
        exit: Usage,
        title: "a running run cannot be held",
        explain: meant!(
            "A hold keeps a waiting run from starting. This run already holds its lease and runs, and \
fastgate never pauses work it has started. Use `fastgate queue cancel` with its ID to end it."
        ),
        next: Some("fastgate queue"),
    },
    Code {
        id: "FG8025",
        exit: CouldNotRun,
        title: "systemd did not take the run's CPU weight",
        explain: meant!(
            "fastgate gives each run's slice a CPU weight before the run starts, so on a busy CPU an \
edit run goes first and a suite yields to it and to work outside fastgate. systemd refused it \
here, so the run went ahead sharing the CPU evenly with everything beside it. The run's own result \
holds. `systemctl --user status` shows whether the user manager works."
        ),
        next: Some("fastgate queue"),
    },
    Code {
        id: "FG8026",
        exit: Usage,
        title: "the configured share was clamped",
        explain: meant!(
            "A project's `[share]` could only reduce the machine's budget, and a checkout's own share \
could only reduce its project's. A value above either limit was read as that limit. fastgate no \
longer reads `[share]`: a run may use the whole machine except what `[reserve]` in the global \
config keeps free."
        ),
        next: Some("fastgate help home-folder"),
    },
    Code {
        id: "FG8028",
        exit: CouldNotRun,
        title: "a compiler CPU loan could not be confirmed",
        explain: meant!(
            "A nested TypeScript check can borrow spare CPU through the queue. When the optional loan \
cannot be authorized, the check uses its base grant. When a return cannot be confirmed, the queue \
can keep the extra lanes charged until the owning lease ends. This warning preserves the check's \
own result."
        ),
        next: Some("fastgate queue"),
    },
    Code {
        id: "FG8031",
        exit: CouldNotRun,
        title: "the queue admission deadline expired",
        explain: meant!(
            "Fastgate reached its admission deadline before granting the request. No command was \
launched. The cause includes the last known reason for waiting when one was recorded."
        ),
        next: Some("fastgate queue"),
    },
    Code {
        id: "FG8033",
        exit: CouldNotRun,
        title: "the completed job hit its memory cap",
        explain: meant!(
            "The retired job proved completion with its own report despite hard-limit events. The cap \
is retained as a lower bound for funding. The observed peak cannot size the next run."
        ),
        next: Some("fastgate queue"),
    },
];
