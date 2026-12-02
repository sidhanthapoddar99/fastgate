use super::*;

const ROOT: &str = "FG_IGNORE_WALK_FIXTURE";
const DIRECTORY: &str = "app/nested/ignored";

#[test]
fn git_ignored_inputs_do_not_open_a_pruned_directory() {
    let pruned = fixture("", "");
    let opens = directory_opens(&pruned.project.root);
    assert!(opens.is_empty(), "opened a pruned directory: {opens}");

    let included = fixture(&format!("include-ignored = ['{DIRECTORY}']"), "");
    let opens = directory_opens(&included.project.root);
    assert!(!opens.is_empty(), "the trace missed the included directory");
}

fn directory_opens(root: &Path) -> String {
    let directory = root.join(DIRECTORY).canonicalize().unwrap();
    let trace = tempfile::NamedTempFile::new().unwrap();
    let (_, module) = module_path!().split_once("::").unwrap();
    let test = format!("{module}::collect_traced_fixture");
    let output = Command::new("strace")
        .args([
            "-f",
            "-qq",
            "-e",
            "trace=open,openat,openat2",
            "-e",
            "signal=none",
        ])
        .arg("-P")
        .arg(directory)
        .arg("-o")
        .arg(trace.path())
        .arg("--")
        .arg(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", &test])
        .env(ROOT, root)
        .output()
        .expect("strace is required to verify which process opened the directory");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    fs::read_to_string(trace.path()).unwrap()
}

#[test]
#[ignore = "run under strace by the directory-open test"]
fn collect_traced_fixture() {
    let root = std::env::var_os(ROOT).expect("the parent creates the fixture");
    let project = load(&LoadOptions::files_only(Find::Upward(root.into()))).unwrap();
    snapshot_project(&project).unwrap();
}
