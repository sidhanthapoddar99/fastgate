//! Table of counted file kinds for the key-vs-selection contract test.

use super::Row;
use super::fixture::{
    APP_YAML, FASTGATE_YAML, IGN_GEN_SH, IGN_GEN_SH_V2, PREP_YAML, START_SH, SVC_YAML, set_mode,
};
use crate::common::write;
use std::fs;
use std::os::unix::fs::symlink;

pub(super) const ALL: &[Row] = &[
    Row {
        name: "boundary_paths",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "app/code.txt", "v2\n"),
        revert: |r| write(r, "app/code.txt", "v1\n"),
    },
    Row {
        name: "used_boundary_paths",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "base/lib.txt", "base2\n"),
        revert: |r| write(r, "base/lib.txt", "base1\n"),
    },
    Row {
        name: "reads_tracked",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "extra/data.txt", "extra2\n"),
        revert: |r| write(r, "extra/data.txt", "extra1\n"),
    },
    Row {
        name: "reads_untracked_new",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "extra/new.txt", "new1\n"),
        revert: |r| fs::remove_file(r.join("extra/new.txt")).unwrap(),
    },
    Row {
        name: "reads_glob_ignored",
        target: "app.ign_glob",
        by_design_unselected: None,
        edit: |r| write(r, "ign_glob/item.txt", "ig2\n"),
        revert: |r| write(r, "ign_glob/item.txt", "ig1\n"),
    },
    Row {
        name: "recipe_command_ignored_script",
        target: "app.ign_recipe",
        by_design_unselected: None,
        edit: |r| write(r, "ign_script/gen.sh", IGN_GEN_SH_V2),
        revert: |r| {
            write(r, "ign_script/gen.sh", IGN_GEN_SH);
            write(r, "ign_out/out.txt", "v1\n");
        },
    },
    Row {
        name: "recipe_reads",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "rec_in/in.txt", "rec2\n"),
        revert: |r| {
            write(r, "rec_in/in.txt", "rec1\n");
            write(r, "rec_out/out.txt", "1:rec1:rlt1\n");
        },
    },
    Row {
        name: "recipe_reads_symlink_target",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "rec_link_target.txt", "rlt2\n"),
        revert: |r| {
            write(r, "rec_link_target.txt", "rlt1\n");
            write(r, "rec_out/out.txt", "1:rec1:rlt1\n");
        },
    },
    Row {
        name: "recipe_writes_tracked",
        target: "app.inc_writes_tracked",
        by_design_unselected: None,
        edit: |r| write(r, "trk_out/out.txt", "tampered\n"),
        revert: |r| write(r, "trk_out/out.txt", "rec1\n"),
    },
    Row {
        name: "recipe_writes_ignored",
        target: "app.inc_writes_ignored",
        by_design_unselected: None,
        edit: |r| write(r, "inc_out/out.txt", "tampered\n"),
        revert: |r| write(r, "inc_out/out.txt", "rec1\n"),
    },
    Row {
        name: "service_reads",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "svc_reads/cfg.txt", "svc2\n"),
        revert: |r| write(r, "svc_reads/cfg.txt", "svc1\n"),
    },
    Row {
        name: "service_command_script",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "svc_dir/start.sh", &format!("{START_SH}# edited\n")),
        revert: |r| write(r, "svc_dir/start.sh", START_SH),
    },
    Row {
        name: "service_reads_ignored",
        target: "app.svc_ign",
        by_design_unselected: None,
        edit: |r| write(r, "svc_ign/cfg.txt", "svci2\n"),
        revert: |r| write(r, "svc_ign/cfg.txt", "svci1\n"),
    },
    Row {
        name: "service_command_ignored_script",
        target: "app.svc_ign",
        by_design_unselected: None,
        edit: |r| write(r, "svc_ign/start.sh", &format!("{START_SH}# edited\n")),
        revert: |r| write(r, "svc_ign/start.sh", START_SH),
    },
    Row {
        name: "boundary_yaml",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| {
            write(
                r,
                ".fastgate/boundaries/app.yaml",
                &APP_YAML.replace("BVAL: '1'", "BVAL: '2'"),
            )
        },
        revert: |r| write(r, ".fastgate/boundaries/app.yaml", APP_YAML),
    },
    Row {
        name: "recipe_yaml",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| {
            write(
                r,
                ".fastgate/recipes/prep.yaml",
                &PREP_YAML.replace("RVAL: '1'", "RVAL: '2'"),
            )
        },
        revert: |r| {
            write(r, ".fastgate/recipes/prep.yaml", PREP_YAML);
            write(r, "rec_out/out.txt", "1:rec1:rlt1\n");
        },
    },
    Row {
        name: "service_yaml",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| {
            write(
                r,
                ".fastgate/resources/svc.yaml",
                &SVC_YAML.replace("SVAL: '1'", "SVAL: '2'"),
            )
        },
        revert: |r| write(r, ".fastgate/resources/svc.yaml", SVC_YAML),
    },
    Row {
        name: "fastgate_yaml",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| {
            write(
                r,
                ".fastgate/fastgate.yaml",
                &format!("{FASTGATE_YAML}checks: {{ reuse: false }}\n"),
            )
        },
        revert: |r| write(r, ".fastgate/fastgate.yaml", FASTGATE_YAML),
    },
    Row {
        name: "symlink_itself",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| {
            let p = r.join("links/link.txt");
            fs::remove_file(&p).unwrap();
            symlink("../link_target_b.txt", &p).unwrap();
        },
        revert: |r| {
            let p = r.join("links/link.txt");
            fs::remove_file(&p).unwrap();
            symlink("../link_target_a.txt", &p).unwrap();
        },
    },
    Row {
        name: "symlink_target",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "link_target_a.txt", "ta2\n"),
        revert: |r| write(r, "link_target_a.txt", "ta1\n"),
    },
    Row {
        name: "symlink_in_boundary_target",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "link_target_c.txt", "tc2\n"),
        revert: |r| write(r, "link_target_c.txt", "tc1\n"),
    },
    Row {
        name: "symlink_dir_target",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "linked_dir/inside.txt", "ld2\n"),
        revert: |r| write(r, "linked_dir/inside.txt", "ld1\n"),
    },
    Row {
        name: "symlink_to_ignored_target",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "ign_target/secret.txt", "sec2\n"),
        revert: |r| write(r, "ign_target/secret.txt", "sec1\n"),
    },
    Row {
        name: "deleted_file",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| fs::remove_file(r.join("app/deleteme.txt")).unwrap(),
        revert: |r| write(r, "app/deleteme.txt", "del\n"),
    },
    Row {
        name: "deleted_reads_file",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| fs::remove_file(r.join("extra/del.txt")).unwrap(),
        revert: |r| write(r, "extra/del.txt", "edel\n"),
    },
    Row {
        name: "renamed_file",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| fs::rename(r.join("app/renameme.txt"), r.join("app/renamed.txt")).unwrap(),
        revert: |r| fs::rename(r.join("app/renamed.txt"), r.join("app/renameme.txt")).unwrap(),
    },
    Row {
        name: "renamed_out_of_boundary",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| fs::rename(r.join("app/ren_out.txt"), r.join("outside_ren.txt")).unwrap(),
        revert: |r| fs::rename(r.join("outside_ren.txt"), r.join("app/ren_out.txt")).unwrap(),
    },
    Row {
        name: "mode_only_change",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| set_mode(&r.join("mode_file.sh"), 0o755),
        revert: |r| set_mode(&r.join("mode_file.sh"), 0o644),
    },
    Row {
        name: "mode_only_boundary",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| set_mode(&r.join("app/mode_app.sh"), 0o755),
        revert: |r| set_mode(&r.join("app/mode_app.sh"), 0o644),
    },
    Row {
        name: "unnamed_ignored_observed_file",
        target: "app.main",
        by_design_unselected: None,
        edit: |r| write(r, "ign_unlisted/observed.txt", "obs2\n"),
        revert: |r| write(r, "ign_unlisted/observed.txt", "obs1\n"),
    },
    Row {
        name: "unnamed_ignored_new_in_wildcard",
        target: "app.wildcard_ign",
        by_design_unselected: Some(
            "Git does not list ignored files and no config line spells into wild/ign_sub/, so changed-only selection does not walk it",
        ),
        edit: |r| write(r, "wild/ign_sub/new.txt", "n1\n"),
        revert: |r| fs::remove_file(r.join("wild/ign_sub/new.txt")).unwrap(),
    },
];
