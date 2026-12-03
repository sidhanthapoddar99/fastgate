use super::*;
use std::process::Command;

const CASE: &str = concat!(
    module_path!(),
    "::the_tool_view_omits_a_mount_it_cannot_inspect"
);
const CHILD: &str = "FG_TEST_INACCESSIBLE_MOUNT";
const HIDDEN: &str = "/run/hidden/mount";
const VISIBLE: &str = "/run/visible";
const FIXTURE: &[&str] = &[
    "--unshare-user",
    "--cap-drop",
    "ALL",
    "--die-with-parent",
    "--proc",
    "/proc",
    "--ro-bind",
    "/usr",
    "/usr",
    "--symlink",
    "usr/lib",
    "/lib",
    "--symlink",
    "usr/lib64",
    "/lib64",
    "--tmpfs",
    "/run",
    "--perms",
    "000",
    "--dir",
    "/run/hidden",
    "--tmpfs",
    HIDDEN,
    "--dir",
    VISIBLE,
];

#[test]
fn the_tool_view_omits_a_mount_it_cannot_inspect() {
    if std::env::var_os(CHILD).is_some() {
        check_tool_view();
        return;
    }
    let out = Command::new("/usr/bin/bwrap")
        .args(FIXTURE)
        .arg("--ro-bind")
        .arg(std::env::current_exe().unwrap())
        .args([
            "/probe",
            "--setenv",
            CHILD,
            "1",
            "/probe",
            "--exact",
            CASE.split_once("::").unwrap().1,
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

fn check_tool_view() {
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
    assert!(mountinfo.lines().any(|line| {
        let mut fields = line.split(' ').skip(4);
        fields.next() == Some(HIDDEN)
            && fields.next().and_then(|mode| mode.split(',').next()) == Some("rw")
    }));
    assert_eq!(
        fs::statx(
            fs::CWD,
            HIDDEN,
            AtFlags::SYMLINK_NOFOLLOW,
            StatxFlags::MNT_ID
        )
        .unwrap_err(),
        rustix::io::Errno::ACCESS
    );
    let excluded = ExcludedMounts { mounts: vec![] };
    let mut args = Vec::new();
    let _pins = excluded
        .tools(&mut args, &[VISIBLE.into()], vec![], false, BTreeSet::new())
        .unwrap();
    let bound: Vec<_> = args
        .windows(3)
        .filter(|window| window[0] == "--ro-bind-fd")
        .map(|window| Path::new(&window[2]))
        .collect();
    assert!(
        !bound.iter().any(|root| Path::new(HIDDEN).starts_with(root)),
        "a recursive bind still exposes the uninspectable mount: {bound:?}",
    );
    assert!(bound.contains(&Path::new(VISIBLE)), "{bound:?}");
}
