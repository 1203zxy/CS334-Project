/* SPDX-License-Identifier: Apache-2.0
 * Original assertions copyright 2018 The gVisor Authors.
 * Standalone runner adaptation of four named tests in fsync.upstream.cc.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void require(int success, const char *what) {
    if (!success) {
        perror(what);
        exit(1);
    }
}

int main(int argc, char **argv) {
    const char *name = argc == 2 ? argv[1] : "";
    if (!strcmp(name, "FsyncTest.TempDirSucceeds")) {
        char path[] = "./gvisor-dir-XXXXXX";
        require(mkdtemp(path) != NULL, "create temporary directory");
        int fd = open(path, O_RDONLY | O_DIRECTORY);
        require(fd >= 0, "open directory");
        require(fsync(fd) == 0, "directory fsync");
        require(close(fd) == 0 && rmdir(path) == 0, "cleanup directory");
    } else {
        int invalid = !strcmp(name, "FsyncTest.CannotFsyncOnUnopenedFd");
        int data_only = !strcmp(name, "FsyncTest.FdatasyncTempFileSucceeds");
        if (!invalid && !data_only && strcmp(name, "FsyncTest.TempFileSucceeds")) {
            return 2;
        }
        char path[] = "./gvisor-file-XXXXXX";
        int created = mkstemp(path);
        require(created >= 0 && close(created) == 0, "create temporary file");
        int fd = open(path, invalid ? O_RDONLY : O_RDWR, 0666);
        require(fd >= 0, "open file");
        if (invalid) {
            require(close(fd) == 0, "close fd");
            require(fsync(fd) == -1 && errno == EBADF, "fsync returns EBADF");
        } else {
            const char data[] = "some data to sync";
            require(write(fd, data, sizeof(data) - 1) == (ssize_t)(sizeof(data) - 1), "whole write");
            int outcome = data_only ? fdatasync(fd) : fsync(fd);
            require(outcome == 0, data_only ? "fdatasync" : "fsync");
            require(close(fd) == 0, "close fd");
        }
        require(unlink(path) == 0, "cleanup file");
    }
    printf("GVISOR-ADAPTED %s ok\n", name);
    return 0;
}
