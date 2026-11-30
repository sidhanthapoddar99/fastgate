// Hold only the first temporary audit-file flush in this test's private home.
#define _GNU_SOURCE
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/syscall.h>
#include <unistd.h>

int fsync(int fd) {
    const char *marker = getenv("FG_TEST_AUDIT_FLUSH_MARKER");
    char descriptor[64], target[4096];
    snprintf(descriptor, sizeof descriptor, "/proc/self/fd/%d", fd);
    ssize_t length = readlink(descriptor, target, sizeof target - 1);
    if (marker && length >= 0) {
        target[length] = 0;
        if (strstr(target, "/observed-v1/.fg-tmp-")) {
            int observed = open(marker, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
            if (observed >= 0) {
                close(observed);
                int gate = eventfd(0, EFD_CLOEXEC);
                if (gate >= 0) {
                    struct pollfd held = {.fd = gate, .events = POLLIN};
                    // A watchdog unwinds the fixture if the production deadline regresses.
                    poll(&held, 1, 8000);
                    close(gate);
                }
            }
        }
    }
    return (int)syscall(SYS_fsync, fd);
}
