//! Fixture for the key-vs-selection contract table.

use crate::common::{Sample, commit, write};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

pub(super) const TARGETS: &[&str] = &[
    "app.main",
    "app.ign_glob",
    "app.ign_recipe",
    "app.inc_writes_tracked",
    "app.inc_writes_ignored",
    "app.svc_ign",
    "app.wildcard_ign",
];

pub(super) const FASTGATE_YAML: &str = "gate: { without: [lint, typecheck] }\n";
const BASE_YAML: &str = "paths: ['base/**']\n";
pub(super) const APP_YAML: &str = "\
paths: ['app/**']
uses: [base]
custom:
  main:
    type: test
    env: { BVAL: '1' }
    run: [sh, -c, 'cat ign_unlisted/observed.txt >/dev/null && cat rec_out/out.txt >/dev/null']
    reads:
      - 'extra/**'
      - 'links/link.txt'
      - 'links/link_ign.txt'
      - 'mode_file.sh'
    recipes: [prep]
    resources: [svc.srv]
  ign_glob:
    type: test
    run: [sh, -c, 'true']
    reads: ['ign_glob/**']
  ign_recipe:
    type: test
    run: [sh, -c, 'cat ign_out/out.txt >/dev/null']
    reads: []
    recipes: [ign_prep]
  inc_writes_tracked:
    type: test
    run: [sh, -c, 'cat trk_out/*.txt >/dev/null']
    reads: []
    recipes: [trk_prep]
  inc_writes_ignored:
    type: test
    run: [sh, -c, 'cat inc_out/*.txt >/dev/null']
    reads: []
    recipes: [inc_prep]
  svc_ign:
    type: test
    run: [sh, -c, 'true']
    reads: []
    resources: [svc_ign.srv]
  wildcard_ign:
    type: test
    run: [sh, -c, 'true']
    reads: ['wild/**']
";
pub(super) const PREP_YAML: &str = "\
env: { RVAL: '1' }
run: [sh, rec_dir/gen.sh]
reads: ['rec_in/**']
writes: ['rec_out/**']
";
const IGN_PREP_YAML: &str = "\
run: [sh, ign_script/gen.sh]
reads: []
writes: ['ign_out/**']
";
const TRK_PREP_YAML: &str = "\
run: [sh, -c, 'mkdir -p trk_out && [ -f trk_out/out.txt ] || cp rec_in/in.txt trk_out/out.txt']
reads: ['rec_in/**']
writes: ['trk_out/**']
";
const INC_PREP_YAML: &str = "\
run: [sh, -c, 'mkdir -p inc_out && [ -f inc_out/out.txt ] || cp rec_in/in.txt inc_out/out.txt']
reads: ['rec_in/**']
writes: ['inc_out/**']
";
pub(super) const SVC_YAML: &str = "\
services:
  srv:
    env: { SVAL: '1' }
    export: [SVAL]
    reads: ['svc_reads/**']
    run:
      - [sh, svc_dir/start.sh]
    ready: [sh, -c, 'true']
    cleanup:
      - [sh, -c, 'true']
";
const SVC_IGN_YAML: &str = "\
services:
  srv:
    env: { SVAL: '1' }
    export: [SVAL]
    reads: ['svc_ign/cfg.txt']
    run:
      - [sh, svc_ign/start.sh]
    ready: [sh, -c, 'true']
    cleanup:
      - [sh, -c, 'true']
";

const GEN_SH: &str = "mkdir -p rec_out && printf '%s:%s:%s\\n' \"$RVAL\" \"$(cat rec_in/in.txt)\" \"$(cat rec_in/link.txt)\" > rec_out/out.txt\n";
pub(super) const IGN_GEN_SH: &str = "mkdir -p ign_out && echo v1 > ign_out/out.txt\n";
pub(super) const IGN_GEN_SH_V2: &str = "mkdir -p ign_out && echo v2 > ign_out/out.txt\n";
pub(super) const START_SH: &str = "true\n";

pub(super) fn set_mode(path: &Path, mode: u32) {
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(mode);
    fs::set_permissions(path, perms).unwrap();
}

pub(super) fn build() -> Sample {
    let sample = Sample::with_config(&[
        ("fastgate.yaml", FASTGATE_YAML),
        ("boundaries/base.yaml", BASE_YAML),
        ("boundaries/app.yaml", APP_YAML),
        ("recipes/prep.yaml", PREP_YAML),
        ("recipes/ign_prep.yaml", IGN_PREP_YAML),
        ("recipes/trk_prep.yaml", TRK_PREP_YAML),
        ("recipes/inc_prep.yaml", INC_PREP_YAML),
        ("resources/svc.yaml", SVC_YAML),
        ("resources/svc_ign.yaml", SVC_IGN_YAML),
    ]);
    let root = sample.dir.path();
    write_files(root);
    write_links(root);
    commit(root, "base fixture for key and selection");
    sample
}

fn write_files(root: &Path) {
    write(
        root,
        ".gitignore",
        "/ign_glob/\n/ign_script/\n/ign_unlisted/\n/ign_target/\n/svc_ign/\n/rec_out/\n/ign_out/\n/inc_out/\n/wild/ign_sub/\n",
    );
    write(root, "app/code.txt", "v1\n");
    write(root, "app/deleteme.txt", "del\n");
    write(root, "app/renameme.txt", "ren\n");
    write(root, "app/ren_out.txt", "renout\n");
    write(root, "app/mode_app.sh", "echo app\n");
    set_mode(&root.join("app/mode_app.sh"), 0o644);
    write(root, "wild/base.txt", "w1\n");
    fs::create_dir_all(root.join("wild/ign_sub")).unwrap();
    write(root, "base/lib.txt", "base1\n");
    write(root, "extra/data.txt", "extra1\n");
    write(root, "extra/del.txt", "edel\n");
    write(root, "ign_glob/item.txt", "ig1\n");
    write(root, "rec_dir/gen.sh", GEN_SH);
    write(root, "ign_script/gen.sh", IGN_GEN_SH);
    write(root, "ign_unlisted/observed.txt", "obs1\n");
    write(root, "ign_target/secret.txt", "sec1\n");
    write(root, "rec_in/in.txt", "rec1\n");
    write(root, "rec_link_target.txt", "rlt1\n");
    write(root, "trk_out/out.txt", "rec1\n");
    write(root, "svc_reads/cfg.txt", "svc1\n");
    write(root, "svc_dir/start.sh", START_SH);
    write(root, "svc_ign/cfg.txt", "svci1\n");
    write(root, "svc_ign/start.sh", START_SH);
    write(root, "link_target_a.txt", "ta1\n");
    write(root, "link_target_b.txt", "tb1\n");
    write(root, "link_target_c.txt", "tc1\n");
    write(root, "linked_dir/inside.txt", "ld1\n");
    write(root, "mode_file.sh", "echo ok\n");
    set_mode(&root.join("mode_file.sh"), 0o644);
}

fn write_links(root: &Path) {
    fs::create_dir_all(root.join("links")).unwrap();
    symlink("../rec_link_target.txt", root.join("rec_in/link.txt")).unwrap();
    symlink("../link_target_a.txt", root.join("links/link.txt")).unwrap();
    symlink("../ign_target/secret.txt", root.join("links/link_ign.txt")).unwrap();
    symlink("../link_target_c.txt", root.join("app/link.txt")).unwrap();
    symlink("../linked_dir", root.join("app/link_dir")).unwrap();
}
