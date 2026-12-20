// SPDX-License-Identifier: MPL-2.0
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { perror(#expr); return __LINE__; } } while (0)

static unsigned char content[98317];

int main(int argc, char **argv) {
    CHECK(argc == 3);
    unsigned seed = strtoul(argv[2], NULL, 10);
    for (size_t i = 0; i < sizeof content; i++)
        content[i] = (i * 29 + (i >> 8) + seed) % 251;
    char cwd[128];
    CHECK(getcwd(cwd, sizeof cwd) && !strcmp(cwd, "/disk/tests"));
    if (!strcmp(argv[1], "write")) {
        int fd = open("pending", O_RDWR | O_CREAT | O_EXCL, 0640);
        CHECK(fd >= 0);
        CHECK(write(fd, content, sizeof content) == sizeof content);
        CHECK(fdatasync(fd) == 0);
        CHECK(ftruncate(fd, sizeof content + 5000) == 0);
        CHECK(pwrite(fd, "end", 3, sizeof content + 4997) == 3);
        CHECK(fsync(fd) == 0 && close(fd) == 0);
        CHECK(rename("pending", "/disk/persistent.bin") == 0);
        int dir = open("/disk", O_RDONLY | O_DIRECTORY);
        CHECK(dir >= 0 && fsync(dir) == 0 && close(dir) == 0);
    } else {
        CHECK(!strcmp(argv[1], "read"));
        int fd = open("../persistent.bin", O_RDONLY);
        CHECK(fd >= 0);
        struct stat st;
        CHECK(fstat(fd, &st) == 0 && st.st_size == sizeof content + 5000);
        CHECK(st.st_nlink == 1 && st.st_blocks > 0 && st.st_mtime > 0);
        CHECK(st.st_uid == getuid() && st.st_gid == getgid() && (st.st_mode & 0777) == 0640);
        static unsigned char data[sizeof content + 5000];
        CHECK(read(fd, data, sizeof data) == sizeof data);
        CHECK(!memcmp(data, content, sizeof content));
        for (size_t i = sizeof content; i < sizeof data - 3; i++) CHECK(!data[i]);
        CHECK(!memcmp(data + sizeof data - 3, "end", 3));
        CHECK(read(fd, data, 1) == 0 && close(fd) == 0);
        CHECK(access("pending", F_OK) < 0 && errno == ENOENT);
    }
    return 0;
}
