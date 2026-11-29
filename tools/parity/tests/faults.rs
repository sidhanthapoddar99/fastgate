//! Lint and typecheck parity on planted faults: for each of Studio's tools, a scratch copy of one
//! unit is checked by Studio's own command and by fast-gate, clean and then with planted faults.
//!
//! Studio's command decides pass or fail by its exit code. The findings fast-gate must report are
//! written out below by hand from the tool's own output, never read through fast-gate's parsers, so
//! a parser that misplaces or rewords a finding cannot agree with itself. Each literal also names
//! the text of Studio's raw report it was written from, which must be there, so a literal that
//! drifts from the tool fails too. The Python commands run the virtual environment's tool directly,
//! not through `uv run`, because `uv run` may sync the environment, and the copy links Studio's.

mod planted;

use fast_gate_lint::{Fix, Level, Tool};
use planted::{Case, Spec, check};

const PY: &[&str] = &["apps/platform-api"];
const PY_LINKS: &[&str] = &["apps/platform-api/.venv"];
/// web-admin and what its types import: web-shared, and the contracts web-shared reads.
const JS: &[&str] = &[
    "apps/web-admin",
    "apps/packages/web-shared",
    "apps/packages/contracts",
    "apps/packages/document-abi",
];
const JS_LINKS: &[&str] = &[
    "apps/web-admin/node_modules",
    "apps/packages/web-shared/node_modules",
    "scripts/node_modules",
];
/// The files Studio's oxfmt step checks in web-admin, from the project root.
const GLOB: &str = "apps/web-admin/**/*.{ts,tsx,mts,cts}";
const API_FAULT: &str = "apps/platform-api/app/fg_fault.py";
const WEB_FAULT: &str = "apps/web-admin/src/fg-fault.ts";

const RUFF: Case = Case {
    folders: PY,
    links: PY_LINKS,
    unit: Spec {
        name: "platform-api-ruff",
        tool: Tool::Ruff,
        root: "apps/platform-api",
        paths: &["."],
        launcher: &[],
        executable: ".venv/bin/ruff",
        args: &[],
        version: "0.17.6",
    },
    studio: &[".venv/bin/ruff", "check", "."],
    report: &[".venv/bin/ruff", "check", "--output-format", "json", "."],
    faults: &[(API_FAULT, "import os\nimport sys\n")],
    found: &[
        (
            API_FAULT,
            Some(1),
            Some(8),
            "F401",
            Level::Error,
            Fix::Safe,
            "`os` imported but unused",
            "`os` imported but unused",
        ),
        (
            API_FAULT,
            Some(2),
            Some(8),
            "F401",
            Level::Error,
            Fix::Safe,
            "`sys` imported but unused",
            "`sys` imported but unused",
        ),
    ],
};

/// mypy's JSON columns count from 0; a note rides beside the two errors.
const MYPY: Case = Case {
    folders: PY,
    links: PY_LINKS,
    unit: Spec {
        name: "platform-api-mypy",
        tool: Tool::Mypy,
        root: "apps/platform-api",
        paths: &["app"],
        launcher: &[],
        executable: ".venv/bin/mypy",
        args: &[],
        version: "2.4.1",
    },
    studio: &[".venv/bin/mypy", "app"],
    report: &[".venv/bin/mypy", "-O", "json", "app"],
    faults: &[(
        API_FAULT,
        "count: int = \"one\"\nname: str = 2\nreveal_type(count)\n",
    )],
    found: &[
        (
            API_FAULT,
            Some(1),
            Some(14),
            "assignment",
            Level::Error,
            Fix::None,
            "Incompatible types in assignment (expression has type \"str\", variable has type \"int\")",
            "\"line\": 1, \"column\": 13",
        ),
        (
            API_FAULT,
            Some(2),
            Some(13),
            "assignment",
            Level::Error,
            Fix::None,
            "Incompatible types in assignment (expression has type \"int\", variable has type \"str\")",
            "\"line\": 2, \"column\": 12",
        ),
        (
            API_FAULT,
            Some(3),
            Some(13),
            "misc",
            Level::Note,
            Fix::None,
            "Revealed type is \"int\"",
            "\"severity\": \"note\"",
        ),
    ],
};

/// oxlint reports a help line apart; fast-gate puts it under the message.
const OXLINT: Case = Case {
    folders: JS,
    links: JS_LINKS,
    unit: Spec {
        name: "web-admin-oxlint",
        tool: Tool::Oxlint,
        root: "apps/web-admin",
        paths: &["src"],
        launcher: &["bun", "--bun"],
        executable: "node_modules/.bin/oxlint",
        args: &["--warn=no-unused-vars"],
        version: "1.95.0",
    },
    studio: &["bun", "--bun", "run", "lint", "--warn=no-unused-vars"],
    report: &[
        "bun",
        "--bun",
        "node_modules/.bin/oxlint",
        "-f",
        "json",
        "--warn=no-unused-vars",
        "src",
    ],
    faults: &[(
        WEB_FAULT,
        "export const isMissing = (x: number) => x === NaN;\nexport function stop(): void {\n  debugger;\n}\nconst unused = 1;\n",
    )],
    found: &[
        (
            WEB_FAULT,
            Some(1),
            Some(47),
            "eslint(use-isnan)",
            Level::Error,
            Fix::Unknown,
            "Checking equality with NaN will always return false\nhelp: Use the `isNaN` function to compare with NaN.",
            "\"line\": 1,\"column\": 47",
        ),
        (
            WEB_FAULT,
            Some(3),
            Some(3),
            "eslint(no-debugger)",
            Level::Error,
            Fix::Unknown,
            "`debugger` statement is not allowed\nhelp: Remove the debugger statement",
            "\"line\": 3,\"column\": 3",
        ),
        (
            WEB_FAULT,
            Some(5),
            Some(7),
            "eslint(no-unused-vars)",
            Level::Warning,
            Fix::Unknown,
            "Variable 'unused' is declared but never used. Unused variables should start with a '_'.\nhelp: Consider removing this declaration.",
            "\"severity\": \"warning\"",
        ),
    ],
};

/// oxfmt names the files only, so the message is fast-gate's own.
const OXFMT_CASE: Case = Case {
    folders: JS,
    links: JS_LINKS,
    unit: Spec {
        name: "web-admin-oxfmt",
        tool: Tool::Oxfmt,
        root: "",
        paths: &[GLOB],
        launcher: &["bun", "--bun", "run"],
        executable: "./scripts/node_modules/.bin/oxfmt",
        args: &[],
        version: "0.80.0",
    },
    studio: &[
        "bun",
        "--bun",
        "run",
        "./scripts/node_modules/.bin/oxfmt",
        "--check",
        GLOB,
    ],
    report: &[
        "bun",
        "--bun",
        "run",
        "./scripts/node_modules/.bin/oxfmt",
        "--list-different",
        GLOB,
    ],
    faults: &[
        (WEB_FAULT, "export const  spaced={a:1}\n"),
        (
            "apps/web-admin/src/fg-fault-two.ts",
            "export const   other = [1,2]\n",
        ),
    ],
    found: &[
        (
            "apps/web-admin/src/fg-fault-two.ts",
            None,
            None,
            "format",
            Level::Error,
            Fix::Safe,
            "the formatter would change this file",
            "apps/web-admin/src/fg-fault-two.ts",
        ),
        (
            WEB_FAULT,
            None,
            None,
            "format",
            Level::Error,
            Fix::Safe,
            "the formatter would change this file",
            "apps/web-admin/src/fg-fault.ts\n",
        ),
    ],
};

const TSC: Case = Case {
    folders: JS,
    links: JS_LINKS,
    unit: Spec {
        name: "web-admin-tsc",
        tool: Tool::Tsc,
        root: "apps/web-admin",
        paths: &[],
        launcher: &["bun", "--bun"],
        executable: "node_modules/.bin/tsc",
        args: &[],
        version: "7.0.2",
    },
    studio: &["bun", "--bun", "run", "typecheck"],
    report: &[
        "bun",
        "--bun",
        "node_modules/.bin/tsc",
        "--noEmit",
        "--pretty",
        "false",
    ],
    faults: &[(
        WEB_FAULT,
        "export const count: number = \"one\";\nexport const name: string = 2;\n",
    )],
    found: &[
        (
            WEB_FAULT,
            Some(1),
            Some(14),
            "TS2322",
            Level::Error,
            Fix::None,
            "Type 'string' is not assignable to type 'number'.",
            "src/fg-fault.ts(1,14): error TS2322",
        ),
        (
            WEB_FAULT,
            Some(2),
            Some(14),
            "TS2322",
            Level::Error,
            Fix::None,
            "Type 'number' is not assignable to type 'string'.",
            "src/fg-fault.ts(2,14): error TS2322",
        ),
    ],
};

#[test]
fn ruff_finds_what_studios_lint_finds() {
    check(&RUFF);
}

#[test]
fn mypy_finds_what_studios_typecheck_finds() {
    check(&MYPY);
}

#[test]
fn oxlint_finds_what_studios_lint_finds() {
    check(&OXLINT);
}

#[test]
fn oxfmt_finds_what_studios_lint_finds() {
    check(&OXFMT_CASE);
}

#[test]
fn tsc_finds_what_studios_typecheck_finds() {
    check(&TSC);
}
