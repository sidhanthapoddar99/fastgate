//! Supporting code, manifests, recipes and services that let every optimization example load
//! cleanly through the real config loader.

pub(super) const TREE: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\", \"services/orders\"]\n",
    ),
    ("Cargo.lock", "version = 4\n"),
    (
        "crates/api/Cargo.toml",
        "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ntest-util = []\n",
    ),
    ("crates/api/src/lib.rs", "pub fn f() {}\n"),
    (
        "crates/store/Cargo.toml",
        "[package]\nname = \"store\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ntest-util = []\nfixtures = []\n",
    ),
    ("crates/store/src/lib.rs", "pub fn f() {}\n"),
    (
        "crates/engine/Cargo.toml",
        "[package]\nname = \"engine\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    ),
    ("crates/engine/src/lib.rs", "pub fn f() {}\n"),
    (
        "services/orders/Cargo.toml",
        "[package]\nname = \"orders\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    ),
    ("services/orders/src/lib.rs", "pub fn f() {}\n"),
    (
        "services/api/pyproject.toml",
        "[project]\nname = \"api\"\nversion = \"0.1.0\"\n[dependency-groups]\ndev = [\"pytest\", \"ruff\", \"mypy\"]\n",
    ),
    ("services/api/uv.lock", "version = 1\n"),
    ("services/api/tests/unit/test_a.py", "def test_a(): pass\n"),
    (
        "services/api/tests/docker/test_d.py",
        "def test_d(): pass\n",
    ),
    (
        "services/api/tests/search/test_s.py",
        "def test_s(): pass\n",
    ),
    ("services/api/tests/port/test_p.py", "def test_p(): pass\n"),
    (
        "services/payments/pyproject.toml",
        "[project]\nname = \"payments\"\nversion = \"0.1.0\"\n[dependency-groups]\ndev = [\"pytest\"]\n",
    ),
    ("services/payments/uv.lock", "version = 1\n"),
    (
        "services/payments/tests/unit/test_u.py",
        "def test_u(): pass\n",
    ),
    (
        "services/payments/tests/provider/test_p.py",
        "def test_p(): pass\n",
    ),
    (
        "apps/a/pyproject.toml",
        "[project]\nname = \"a\"\nversion = \"0.1.0\"\n[dependency-groups]\ndev = [\"pytest\"]\n",
    ),
    ("apps/a/uv.lock", "version = 1\n"),
    ("apps/a/tests/test_a.py", "def test_a(): pass\n"),
    (
        "web/package.json",
        "{\"name\":\"web\",\"private\":true,\"devDependencies\":{\"vitest\":\"5.1.2\",\"typescript\":\"6.0.2\"}}\n",
    ),
    ("web/bun.lock", "{}\n"),
    (
        "web/tsconfig.json",
        "{\"compilerOptions\":{\"strict\":true}}\n",
    ),
    ("web/src/main.ts", "export {};\n"),
    ("web/src/main.test.ts", "export {};\n"),
    ("web/src/generated/api.ts", "export {};\n"),
    ("web/tests/manual.test.ts", "export {};\n"),
    (
        "packages/contracts/package.json",
        "{\"name\":\"contracts\",\"private\":true,\"devDependencies\":{\"vitest\":\"5.1.2\",\"typescript\":\"6.0.2\"}}\n",
    ),
    ("packages/contracts/tsconfig.json", "{}\n"),
    ("packages/contracts/src/a.ts", "export {};\n"),
    ("packages/catalog/item.txt", "a\n"),
    (
        "packages/ui/package.json",
        "{\"name\":\"ui\",\"private\":true,\"devDependencies\":{\"vitest\":\"5.1.2\",\"typescript\":\"6.0.2\"}}\n",
    ),
    ("packages/ui/tsconfig.json", "{}\n"),
    ("packages/ui/src/a.ts", "export {};\n"),
    (
        "worker/package.json",
        "{\"name\":\"worker\",\"private\":true,\"devDependencies\":{\"vitest\":\"5.1.2\",\"typescript\":\"6.0.2\"}}\n",
    ),
    ("worker/tsconfig.json", "{}\n"),
    ("worker/src/a.ts", "export {};\n"),
    ("schema/api.json", "{}\n"),
    ("testdata/a.json", "{}\n"),
    ("docs/manual/a.md", "# manual\n"),
    ("deny.toml", "\n"),
    ("firmware/a.c", "int main() { return 0; }\n"),
    ("scripts/copy-sources.ts", "\n"),
    ("scripts/build-engine.sh", "#!/bin/sh\n"),
    ("scripts/licences.sh", "#!/bin/sh\n"),
    ("scripts/links.sh", "#!/bin/sh\n"),
    ("scripts/test-firmware.sh", "#!/bin/sh\n"),
    ("scripts/check.sh", "#!/bin/sh\n"),
];

pub(super) const SUPPORT: &[(&str, &str)] = &[
    (
        ".fastgate/recipes/sources.yaml",
        "run: [sh, scripts/check.sh]\nreads: [packages/**]\nwrites: [out/sources/**]\n",
    ),
    (
        ".fastgate/resources/database.yaml",
        "services:\n  postgres:\n    args: { seed: default }\n    run: [sh, scripts/check.sh, \"{seed}\"]\n    refresh: [sh, scripts/check.sh]\n    export: [DB_URL]\n",
    ),
    (
        ".fastgate/resources/search.yaml",
        "services:\n  index:\n    run: [sh, scripts/check.sh]\n    export: [SEARCH_URL]\n",
    ),
];
