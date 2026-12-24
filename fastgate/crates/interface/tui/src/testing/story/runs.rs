//! The sixteen newest commands, newest first, and the logs of two that failed.

pub(crate) mod graphs;
mod logs;
mod made;

use super::{AGENT_KS, CSWAP, DOCS, FASTGATE, HARBOR, HOME, at};
use fastgate_status::CommandRun;
pub(crate) use logs::logs;
pub(super) use made::shown_by;
use made::{Ran, failing, gate, lint, run};

/// The run whose `api` met the newest cause, and the one that a person opens on Friday.
pub(super) const TODAY: &str = "1a2416f2a10-41d07";
pub(super) const FRIDAY: &str = "1a23c7a0e48-3b5c1";

pub(super) fn log_of(project: &str, run: &str, target: &str) -> String {
    format!("{HOME}/.fastgate/runs/{project}/{run}/{target}.log")
}

pub(super) fn listed() -> Vec<CommandRun> {
    let mut runs = today();
    runs.extend(before());
    runs
}

fn today() -> Vec<CommandRun> {
    let t = |clock| at(0, clock);
    let (cap, test) = (super::causes::failure, "test");
    let rest = [
        ("web", Some(58)),
        ("vector", Some(104)),
        ("db-migrations", Some(49)),
    ];
    let mut newest = gate(
        run(
            "1a24179a3f2-42e80",
            HARBOR,
            "slot-2",
            t("14:27"),
            [12, 9, 88, 47, 5],
            &[
                Ran(test, "api", 21, [88, 47], 83, 9.4, 11.6, [1208, 0, 4]),
                Ran("lint", "lint", 21, [0, 9], 1, 3.1, 0.9, [0; 3]),
            ],
        ),
        &[&rest[..], &[("types", Some(60))]].concat(),
    );
    newest.args = Some(vec!["--all".into()]);
    let all = [
        &rest[..],
        &[("api", Some(140)), ("lint", Some(9)), ("types", None)],
    ]
    .concat();
    vec![
        newest,
        failing(
            run(
                "1a24177b0c5-42d1e",
                HARBOR,
                "slot-3",
                t("14:24"),
                [0, 4, 20, 32, 2],
                &[Ran(test, "web", 4, [20, 32], 19, 9.0, 6.0, [182, 1, 0])],
            ),
            cap("sidebar"),
        ),
        gate(
            run(
                "1a241739d81-42a94",
                FASTGATE,
                "slot-4",
                t("14:19"),
                [37, 7, 96, 45, 7],
                &[
                    Ran(test, "fastgate", 44, [80, 61], 49, 14.2, 9.3, [2310, 0, 6]),
                    Ran("typecheck", "typecheck", 44, [96, 0], 2, 16.0, 5.1, [0; 3]),
                    Ran("lint", "lint", 44, [0, 18], 1, 20.0, 4.4, [0; 3]),
                ],
            ),
            &[
                ("cli", Some(21)),
                ("docs", Some(4)),
                ("tui", Some(12)),
                ("status", Some(9)),
                ("store", Some(16)),
                ("queue", Some(33)),
                ("exec", Some(28)),
                ("base", Some(3)),
                ("diag", Some(2)),
                ("slop", Some(5)),
                ("link", Some(6)),
            ],
        ),
        run(
            "1a2416c4f77-4297b",
            FASTGATE,
            "slot-4",
            t("14:11"),
            [0, 6, 80, 81, 5],
            &[Ran(
                test,
                "fastgate",
                6,
                [80, 81],
                59,
                14.2,
                9.1,
                [2310, 0, 6],
            )],
        ),
        failing(
            run(
                TODAY,
                HARBOR,
                "slot-2",
                t("14:02"),
                [0, 5, 80, 50, 5],
                &[Ran(test, "api", 5, [80, 50], 69, 9.4, 11.4, [1205, 3, 4])],
            ),
            cap("create"),
        ),
        gate(
            run(
                "1a2416a88b3-40f12",
                AGENT_KS,
                "main",
                t("13:55"),
                [0, 3, 0, 20, 1],
                &[Ran(test, "rust", 3, [0, 20], 3, 9.0, 2.2, [412, 0, 0])],
            ),
            &[
                ("links", Some(3)),
                ("schema", Some(2)),
                ("viewer", Some(19)),
            ],
        ),
        failing(
            gate(
                run(
                    "1a24163a2d9-40b64",
                    CSWAP,
                    "main",
                    t("13:48"),
                    [0, 6, 0, 0, 0],
                    &[],
                ),
                &[],
            ),
            cap("uv"),
        ),
        gate(
            run(
                "1a2415f0c32-40987",
                DOCS,
                "main",
                t("13:40"),
                [0, 2, 0, 8, 1],
                &[Ran(test, "build", 2, [0, 8], 10, 2.0, 0.8, [31, 0, 0])],
            ),
            &[("links", Some(3))],
        ),
        gate(
            run(
                "1a241571e60-4077a",
                HARBOR,
                "slot-3",
                t("13:31"),
                [0, 11, 0, 0, 3],
                &[],
            ),
            &all,
        ),
        failing(
            run(
                "1a241470a1c-3fe09",
                HARBOR,
                "slot-2",
                t("13:12"),
                [0, 6, 85, 56, 4],
                &[Ran(test, "api", 6, [85, 56], 73, 9.4, 11.5, [1205, 3, 4])],
            ),
            cap("create"),
        ),
    ]
}

fn before() -> Vec<CommandRun> {
    let test = "test";
    let harbor = |id: &str, clock, parts: [u64; 5], tested| {
        let start = parts[0] + parts[1];
        let api = Ran(
            test,
            "api",
            start,
            [parts[2], parts[3]],
            71,
            9.4,
            11.2,
            [1196, 0, 4],
        );
        let web = Ran(test, "web", start, [24, tested], 17, 9.0, 5.9, [183, 0, 0]);
        let lint = Ran("lint", "lint", start, [0, 9], 1, 3.1, 0.9, [0; 3]);
        gate(
            run(id, HARBOR, "slot-3", at(2, clock), parts, &[api, web, lint]),
            &[
                ("vector", Some(104)),
                ("db-migrations", Some(49)),
                ("types", None),
            ],
        )
    };
    let mut edited = failing(
        gate(
            run(
                FRIDAY,
                HARBOR,
                "slot-3",
                at(1, "16:48"),
                [18, 8, 112, 64, 4],
                &[
                    Ran(test, "api", 26, [112, 64], 96, 9.4, 13.1, [1205, 3, 4]),
                    Ran(test, "web", 26, [21, 31], 17, 9.0, 6.0, [183, 0, 0]),
                    Ran("lint", "lint", 26, [0, 9], 1, 3.1, 0.9, [0; 3]),
                ],
            ),
            &[
                ("vector", Some(104)),
                ("db-migrations", Some(49)),
                ("types", None),
            ],
        ),
        super::causes::failure("rename"),
    );
    edited.edited = Some("2 files changed while it ran, so this result is for older code.".into());
    let mut older = harbor("1a237d02b19-32a7f", "15:20", [0, 8, 88, 60, 4], 33);
    older.fastgate = "0.1.229".into();
    vec![
        run(
            "1a23cd1f7a4-3c0de",
            HARBOR,
            "slot-1",
            at(1, "18:20"),
            [0, 4, 80, 16, 4],
            &[Ran(test, "vector", 4, [80, 16], 62, 8.0, 7.7, [96, 0, 0])],
        ),
        edited,
        failing(
            lint(
                "1a23c2b96f1-3ac55",
                FASTGATE,
                "slot-1",
                at(1, "15:21"),
                [0, 1, 0, 19, 1],
                &[Ran("lint", "lint", 1, [0, 19], 0, 20.0, 4.4, [0; 3])],
            ),
            super::causes::failure("grant"),
        ),
        harbor("1a2381f4c06-33b12", "17:05", [4, 8, 92, 62, 4], 35),
        harbor("1a23809b3e8-33984", "16:40", [0, 8, 90, 62, 4], 34),
        older,
    ]
}
