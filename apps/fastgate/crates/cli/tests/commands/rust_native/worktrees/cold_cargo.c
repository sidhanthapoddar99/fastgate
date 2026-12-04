// Exercise the same directory and filesystem calls as the pinned Cargo build.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <sys/vfs.h>
#include <unistd.h>

static const char SCRIPT[] =
    ".fastgate-settings/rustup/toolchains/1.100.1-test-fixture/bin/cargo-script";

static void target_path(char *path, const char *target, const char *name) {
    int written = snprintf(path, PATH_MAX, "%s/%s", target, name);
    if (written < 0 || written >= PATH_MAX) {
        fputs("fixture Cargo target path is too long\n", stderr);
        exit(2);
    }
}

static void build_lock(const char *profile, const char *name) {
    char path[PATH_MAX];
    target_path(path, profile, name);
    int fd = open(path, O_RDWR | O_CREAT | O_CLOEXEC, 0600);
    struct statfs filesystem;
    if (fd < 0 || statfs(path, &filesystem) != 0 ||
        flock(fd, LOCK_EX | LOCK_NB) != 0 || close(fd) != 0) {
        perror("fixture Cargo build lock");
        exit(2);
    }
}

static void setup_target(const char *target) {
    struct statx root;
    char profile[PATH_MAX];
    target_path(profile, target, "debug");
    if (statx(AT_FDCWD, target, AT_STATX_SYNC_AS_STAT, STATX_ALL, &root) != 0 ||
        !S_ISDIR(root.stx_mode)) {
        perror("fixture Cargo target");
        exit(2);
    }
    if (mkdir(profile, 0777) != 0) {
        if (errno == EEXIST) {
            return;
        }
        perror("fixture Cargo profile");
        exit(2);
    }
    struct statfs filesystem;
    if (statfs(target, &filesystem) != 0) {
        perror("fixture Cargo mount");
        exit(2);
    }
    build_lock(profile, ".cargo-build-lock");
    build_lock(profile, ".cargo-lock");
}

int main(int argc, char **argv) {
    if (argc > 2 && strcmp(argv[1], "clippy") == 0 &&
        strcmp(argv[2], "--version") != 0) {
        const char *target = getenv("CARGO_TARGET_DIR");
        if (target == NULL) {
            fputs("fixture Cargo target is missing\n", stderr);
            return 2;
        }
        setup_target(target);
    }
    argv[0] = (char *)SCRIPT;
    execv(SCRIPT, argv);
    perror("fixture Cargo script");
    return 2;
}
