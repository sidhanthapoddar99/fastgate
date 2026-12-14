use super::*;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::SystemTime;

/// A release in a local folder, the home's `tools` folder, and the tool that names both.
struct Release {
    dir: tempfile::TempDir,
    tool: &'static Tool,
}

const SAYS: &str = "#!/bin/sh\necho 'probe 1.0'\n";

impl Release {
    fn new(program: &str) -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let inside = dir.path().join("probe-1.0/probe");
        fs::create_dir(inside.parent().expect("a folder")).expect("a folder");
        fs::write(&inside, program).expect("a program");
        let open = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        fs::set_permissions(&inside, open).expect("an executable");
        let packed = dir.path().join("probe.tar.gz");
        let (from, to) = (dir.path().as_os_str(), packed.as_os_str());
        let words = [
            "-czf".as_ref(),
            to,
            "-C".as_ref(),
            from,
            "probe-1.0".as_ref(),
        ];
        run("tar", &words).expect("an archive");
        let sum = hex::encode(Sha256::digest(fs::read(&packed).expect("the archive")));
        let url = format!("file://{}", packed.display());
        let tool = tool(url, sum);
        Self { dir, tool }
    }

    fn tools(&self) -> PathBuf {
        self.dir.path().join("tools")
    }

    /// What lies in the tool's folder of the home.
    fn kept(&self) -> Vec<String> {
        let entries = fs::read_dir(self.tools().join("probe")).expect("the tool's folder");
        let names = entries.map(|entry| entry.expect("an entry").file_name());
        let mut names: Vec<String> = names.map(|name| name.display().to_string()).collect();
        names.sort();
        names
    }
}

fn tool(url: String, sha256: String) -> &'static Tool {
    let archive = Archive {
        os: std::env::consts::OS,
        arch: &[std::env::consts::ARCH],
        url: url.leak(),
        sha256: sha256.leak(),
        program: "probe",
    };
    Box::leak(Box::new(Tool {
        name: "probe",
        version: "1.0",
        files: vec![archive].leak(),
    }))
}

#[test]
fn a_tool_is_fetched_once_and_then_found() {
    let release = Release::new(SAYS);
    let program = release.tools().join("probe/1.0/probe");
    fs::create_dir_all(release.tools().join("probe/.fetch-killed")).expect("a part of a fetch");
    assert_eq!(
        release.tool.get(&release.tools()),
        Found::Fetched(program.clone())
    );
    fs::remove_file(release.dir.path().join("probe.tar.gz")).expect("the release goes");
    assert_eq!(release.tool.get(&release.tools()), Found::Ready(program));
    assert_eq!(release.kept(), ["1.0", "lock"]);
}

#[test]
fn a_file_with_another_sum_is_deleted_and_never_started() {
    let release = Release::new("#!/bin/sh\n: > \"$0.started\"\n");
    let wrong = tool(release.tool.files[0].url.to_owned(), "0".repeat(64));
    let Found::Missing(Some(why)) = wrong.get(&release.tools()) else {
        panic!("the file was taken");
    };
    assert!(why.contains("so it was deleted"), "{why}");
    assert_eq!(release.kept(), ["1.0.missed", "lock"]);
}

#[test]
fn a_failed_fetch_is_told_once_and_tried_again_after_a_day() {
    let release = Release::new(SAYS);
    let packed = release.dir.path().join("probe.tar.gz");
    let away = release.dir.path().join("away");
    fs::rename(&packed, &away).expect("the release goes");
    let first = release.tool.get(&release.tools());
    assert!(
        matches!(&first, Found::Missing(Some(why)) if why.starts_with("curl failed")),
        "{first:?}"
    );
    fs::rename(&away, &packed).expect("the release is back");
    assert_eq!(release.tool.get(&release.tools()), Found::Missing(None));
    let missed = release.tools().join("probe/1.0.missed");
    let file = File::options().write(true).open(missed).expect("the note");
    let before = SystemTime::now() - AGAIN_AFTER - Duration::from_secs(1);
    file.set_modified(before).expect("an older note");
    let again = release.tool.get(&release.tools());
    assert!(matches!(again, Found::Fetched(_)), "{again:?}");
    assert_eq!(release.kept(), ["1.0", "lock"]);
}

#[test]
fn a_program_that_cannot_start_is_not_kept() {
    let release = Release::new("#!/nonexistent/shell\n");
    let found = release.tool.get(&release.tools());
    assert!(matches!(found, Found::Missing(Some(_))), "{found:?}");
    assert_eq!(release.kept(), ["1.0.missed", "lock"]);
}

#[test]
fn of_many_runs_at_once_one_fetches_and_all_get_the_tool() {
    let release = Release::new(SAYS);
    let fetched = AtomicU32::new(0);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| match release.tool.get(&release.tools()) {
                Found::Fetched(_) => {
                    fetched.fetch_add(1, Ordering::SeqCst);
                }
                found => assert!(matches!(found, Found::Ready(_)), "{found:?}"),
            });
        }
    });
    assert_eq!(fetched.into_inner(), 1);
}

#[test]
fn a_home_that_cannot_be_written_gives_a_reason() {
    let release = Release::new(SAYS);
    // A file in the folder's place stops root too, as no permission does.
    fs::write(release.tools(), "").expect("a file");
    let found = release.tool.get(&release.tools());
    assert!(matches!(found, Found::Missing(Some(_))), "{found:?}");
}

#[test]
fn a_machine_without_a_file_gets_none_and_no_word() {
    let none = Tool {
        name: "probe",
        version: "1.0",
        files: &[],
    };
    assert_eq!(none.get(Path::new("/nonexistent")), Found::Missing(None));
}
