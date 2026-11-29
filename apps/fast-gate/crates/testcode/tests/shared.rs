//! The shared-state rules: fixed ports, fixed paths outside a temporary folder, environment
//! changes nothing restores, and fixed database names, per language.

use fast_gate_testcode::{Lang, Policy, Share, check_file};

fn shares(path: &str, src: &str) -> Vec<Share> {
    let lang = Lang::of(path).expect("a language");
    check_file(path, lang, src, &Policy::default())
        .expect("parsed")
        .shares
}

/// (rule, what) of each use, in source order.
fn summary(path: &str, src: &str) -> Vec<(String, String)> {
    let mut all = shares(path, src);
    all.sort_by_key(|s| (s.line, s.column));
    all.into_iter()
        .map(|s| (s.rule.id().to_owned(), s.what))
        .collect()
}

fn row(rule: &str, what: &str) -> (String, String) {
    (rule.to_owned(), what.to_owned())
}

const RUST: &str = r#"
#[tokio::test]
async fn serves_on_a_fixed_port() {
    let fixed = TcpListener::bind("127.0.0.1:8420").await.unwrap();
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pair = std::net::TcpListener::bind(("127.0.0.1", 9000)).unwrap();
    let refused = TcpStream::connect("127.0.0.1:9").await;
    let query = sqlx::query("SELECT $1").bind(8080);
    std::fs::write("/tmp/report.json", "{}").unwrap();
    std::fs::write(std::env::temp_dir().join("cache.bin"), b"").unwrap();
    std::fs::write(dir.path().join("own.txt"), "").unwrap();
    std::fs::create_dir_all(Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out")).unwrap();
    unsafe { std::env::set_var("RUST_LOG", "debug") };
    unsafe { std::env::set_var("TZ", "UTC") };
    unsafe { std::env::remove_var("TZ") };
    let pool = PgPool::connect("postgres://u@localhost:5432/studio_test").await.unwrap();
    let fake = PgPool::connect_lazy("postgres://u@127.0.0.1:9/offline");
    sqlx::query("ALTER DATABASE studio_test SET timezone TO 'UTC'").execute(&pool).await.unwrap();
    sqlx::query(&format!("CREATE DATABASE {name}")).execute(&pool).await.unwrap();
}
"#;

#[test]
fn rust_finds_each_kind_spelled_with_literals_only() {
    assert_eq!(
        summary("tests/shared.rs", RUST),
        [
            row("test-fixed-port", "port 8420"),
            row("test-fixed-port", "port 9000"),
            row("test-shared-path", "/tmp/report.json"),
            row("test-shared-path", "<temp>/cache.bin"),
            row("test-shared-path", "<checkout>/target/out"),
            row("test-global-env", "environment variable `RUST_LOG`"),
            row("test-shared-database", "database `studio_test`"),
            row("test-shared-database", "database `studio_test`"),
        ]
    );
    let all = shares("tests/shared.rs", RUST);
    let port = all
        .iter()
        .find(|s| s.what == "port 8420")
        .expect("the fixed port");
    assert!(port.message().contains("binds port 8420") && port.message().contains("local_addr()"));
    assert!(
        all.iter()
            .all(|s| s.test.as_deref() == Some("serves_on_a_fixed_port"))
    );
}

const PYTHON: &str = r#"
import os
from unittest import mock

def test_server():
    server = HTTPServer(("127.0.0.1", 8765), Handler)
    app.run(port=5000)
    open("/tmp/out.txt", "w").write("x")
    open("/tmp/in.txt").read()
    open("notes.txt", newline="").read()
    Path("results.json").write_text("{}")
    (tmp_path / "own.json").write_text("{}")
    os.environ["MODE"] = "test"
    conn = psycopg.connect("host=localhost port=5432 dbname=application")
    client.get("/api/login", params={"origin": "http://localhost:5290"})

def test_scoped(monkeypatch):
    monkeypatch.setenv("MODE", "x")
    with mock.patch.dict(os.environ, {"A": "1"}):
        os.environ["B"] = "2"
    saved = os.environ.get("C")
    os.environ["C"] = "3"
    try:
        run()
    finally:
        os.environ["C"] = saved

def test_moves(monkeypatch, tmp_path):
    os.chdir(tmp_path)
    open("local.txt", "w").write("x")
"#;

#[test]
fn python_finds_each_kind_and_leaves_scoped_changes_alone() {
    assert_eq!(
        summary("tests/test_shared.py", PYTHON),
        [
            row("test-fixed-port", "port 8765"),
            row("test-fixed-port", "port 5000"),
            row("test-shared-path", "/tmp/out.txt"),
            row("test-shared-path", "results.json"),
            row("test-global-env", "environment variable `MODE`"),
            row("test-shared-database", "database `application`"),
            row("test-global-env", "the working directory"),
        ]
    );
    let all = shares("tests/test_shared.py", PYTHON);
    let mode = all
        .iter()
        .find(|s| s.what.contains("MODE"))
        .expect("the MODE change");
    assert!(mode.message().contains("monkeypatch.setenv"));
}

const BUN: &str = r#"
import { afterEach, expect, test } from "bun:test";

const saved = process.env.HOME;
afterEach(() => { process.env.HOME = saved; });

test("serves", async () => {
  const server = Bun.serve({ port: 3000, fetch: () => new Response("") });
  const free = Bun.serve({ port: 0, fetch: () => new Response("") });
  app.listen(4000);
  await fetch("http://localhost:5290/api");
  writeFileSync("/tmp/fixture.json", "{}");
  writeFileSync(join(tmpdir(), "shared.log"), "");
  writeFileSync(join(dir, "own.log"), "");
  await Bun.write(`${root}/x.txt`, "");
  writeFileSync(join(__dirname, "snapshot.txt"), "");
  process.env.HOME = "/nowhere";
  process.env.API_KEY = "k";
  delete process.env.TOKEN;
  const prior = process.env.PORT;
  process.env.PORT = "1";
  try { run(); } finally { process.env.PORT = prior; }
});
"#;

#[test]
fn javascript_finds_each_kind_and_a_teardown_restores() {
    assert_eq!(
        summary("src/serve.test.ts", BUN),
        [
            row("test-fixed-port", "port 3000"),
            row("test-fixed-port", "port 4000"),
            row("test-fixed-port", "port 5290"),
            row("test-shared-path", "/tmp/fixture.json"),
            row("test-shared-path", "<temp>/shared.log"),
            row("test-shared-path", "<checkout>/snapshot.txt"),
            row("test-global-env", "environment variable `API_KEY`"),
            row("test-global-env", "environment variable `TOKEN`"),
        ]
    );
    let all = shares("src/serve.test.ts", BUN);
    let fetch = all
        .iter()
        .find(|s| s.what == "port 5290")
        .expect("the fetch");
    assert!(fetch.message().contains("connects to port 5290"));
}

#[test]
fn every_shared_state_rule_warns_and_an_allow_with_a_reason_silences_it() {
    let src = "#[test]\nfn t() {\n    // fast-gate: allow test-fixed-port -- the port is the contract under test\n    \
               TcpListener::bind(\"127.0.0.1:8420\").unwrap();\n    TcpListener::bind(\"127.0.0.1:8421\").unwrap();\n}\n";
    let checked = check_file("tests/a.rs", Lang::Rust, src, &Policy::default()).expect("parsed");
    let found: Vec<_> = checked.findings.iter().map(|f| (f.line, f.level)).collect();
    assert_eq!(found, [(Some(5), fast_gate_findings::Level::Warning)]);
}

#[test]
fn a_restore_puts_back_a_saved_value_and_a_second_literal_is_a_new_change() {
    let src = "#[test]\nfn t() {\n    unsafe { std::env::set_var(\"V\", \"1.0.0\") };\n    \
               unsafe { std::env::set_var(\"V\", \"1.0.1\") };\n    \
               let saved = std::env::var(\"W\").ok();\n    unsafe { std::env::set_var(\"W\", \"x\") };\n    \
               restore(\"W\", saved);\n    unsafe { std::env::set_var(\"U\", \"x\") };\n    \
               unsafe { std::env::remove_var(\"U\") };\n}\n";
    let found: Vec<_> = summary("tests/env.rs", src)
        .into_iter()
        .map(|(_, what)| what)
        .collect();
    assert_eq!(
        found,
        [
            "environment variable `V`",
            "environment variable `V`",
            "environment variable `W`"
        ]
    );
}

#[test]
fn a_helper_in_a_tests_folder_is_read_whole() {
    let src = "import os\n\ndef start(database):\n    os.environ[\"DATABASE_URL\"] = database\n";
    assert_eq!(
        summary("app/tests/support/http_fixture.py", src),
        [row(
            "test-global-env",
            "environment variable `DATABASE_URL`"
        )]
    );
    assert!(Lang::Python.is_test_code("app/tests/conftest.py"));
    assert!(!Lang::Python.is_test_code("app/src/settings.py"));
}

#[test]
fn a_loop_over_saved_names_restores_and_a_script_keeps_its_environment_to_itself() {
    let restored = "test(\"t\", () => {\n  const saved = { A: process.env.A };\n  try {\n    \
                    process.env.A = \"1\";\n  } finally {\n    for (const name of [\"A\"]) process.env[name] = saved[name];\n  }\n});\n";
    assert_eq!(summary("src/a.test.ts", restored), []);
    let script = "const [input] = process.argv.slice(2);\nprocess.env.MODE = \"fixture\";\n";
    assert_eq!(summary("scripts/test/start.ts", script), []);
    let python = "import os\n\ndef main():\n    os.environ[\"A\"] = \"1\"\n\nif __name__ == \"__main__\":\n    main()\n";
    assert_eq!(summary("app/tests/support/serve.py", python), []);
    let unexported =
        "for (const [key, value] of Object.entries(defaults)) process.env[key] = value;\n";
    assert_eq!(summary("scripts/test/browser.ts", unexported), []);
    let exported = format!("export const start = () => {{}};\n{unexported}");
    assert_eq!(
        summary("scripts/test/browser.ts", &exported),
        [row(
            "test-global-env",
            "the environment variables `key` names"
        )]
    );
    let imported = "import os\n\ndef start():\n    os.environ[\"A\"] = \"1\"\n";
    assert_eq!(summary("app/tests/support/serve.py", imported).len(), 1);
}
