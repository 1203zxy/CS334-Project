// SPDX-License-Identifier: MPL-2.0
// Independent VFS regression. The JSONL file contains test records only.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(cond) do { if (!(cond)) { \
    dprintf(2, "line %d failed: %s (errno=%d)\n", __LINE__, #cond, errno); \
    return __LINE__; \
} } while (0)

static int verify(const char *path, const char *expected) {
    char buf[512];
    int fd = open(path, O_RDONLY);
    CHECK(fd >= 0);
    CHECK(read(fd, buf, sizeof buf) == strlen(expected));
    CHECK(!memcmp(buf, expected, strlen(expected)) && !close(fd));
    return 0;
}

static int lock_check(int fd, int released) {
    pid_t owner = getpid(), child = fork();
    CHECK(child >= 0);
    if (!child) {
        struct flock l = {.l_type=F_RDLCK, .l_whence=SEEK_SET, .l_start=5, .l_len=1};
        CHECK(!fcntl(fd, F_GETLK, &l));
        if (released) {
            CHECK(l.l_type == F_UNLCK);
        } else {
            dprintf(1, "blocking lock start=%ld length=%ld\n", (long)l.l_start, (long)l.l_len);
            CHECK(l.l_type == F_WRLCK && l.l_pid == owner && l.l_start == 0 && l.l_len == 8);
            l.l_type = F_RDLCK;
            CHECK(fcntl(fd, F_SETLK, &l) == -1 && errno == EAGAIN);
        }
        _exit(0);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    return 0;
}

static int security(const char *dir) {
    CHECK(!chdir(dir));
    CHECK(!mkdir("private", 0600));
    CHECK(open("private/hidden", O_CREAT|O_RDWR, 0600) == -1 && errno == EACCES);
    CHECK(!chmod("private", 0700) && !rmdir("private"));
    int fd = open("guard", O_CREAT|O_EXCL|O_RDWR, 0600);
    CHECK(fd >= 0 && write(fd, "data", 4) == 4);
    // At EOF a regular file is still ready. Only report requested events.
    struct pollfd p = {.fd=fd, .events=POLLIN|POLLOUT};
    CHECK(poll(&p, 1, 0) == 1 && p.revents == (POLLIN|POLLOUT));
    p.events = POLLIN;
    CHECK(poll(&p, 1, 0) == 1 && p.revents == POLLIN);
    p.events = 0;
    CHECK(poll(&p, 1, 0) == 0 && p.revents == 0);
    char target[16] = "unchanged";
    CHECK(readlinkat(AT_FDCWD, "guard", target, sizeof target) == -1 && errno == EINVAL);
    CHECK(readlinkat(AT_FDCWD, "absent", target, sizeof target) == -1 && errno == ENOENT);
    CHECK(!strcmp(target, "unchanged"));
    CHECK(!fchmod(fd, 0400));
    CHECK(open("guard", O_WRONLY|O_TRUNC) == -1 && errno == EACCES);
    CHECK(unlink("guard/") == -1 && errno == ENOTDIR);
    // Exercise both a page-ending terminator and a name crossing a page.
    static _Alignas(4096) char paths[8192];
    strcpy(paths + 4090, "guard");
    CHECK(!verify(paths + 4090, "data"));
    strcpy(paths + 4094, "guard");
    CHECK(!verify(paths + 4094, "data"));
    memset(paths, 'x', 4096);
    paths[4096] = 0;
    CHECK(open(paths, O_RDONLY) == -1 && errno == ENAMETOOLONG);
    int ro = open("guard", O_RDONLY);
    struct flock l = {.l_type=F_WRLCK, .l_whence=SEEK_SET, .l_len=4};
    CHECK(ro >= 0 && fcntl(ro, F_SETLK, &l) == -1 && errno == EBADF);
    CHECK(pwrite(ro, "bad", 3, 0) == -1 && errno == EBADF && !close(ro));
    CHECK(!fcntl(fd, F_SETLK, &l));
    l.l_start = 4;
    CHECK(!fcntl(fd, F_SETLK, &l) && !lock_check(fd, 0));
    int other = dup(fd);
    CHECK(other >= 0 && !close(other) && !lock_check(fd, 1));
    CHECK(!unlink("guard"));
    char data[4];
    CHECK(pread(fd, data, 4, 0) == 4 && !memcmp(data, "data", 4) && !close(fd));
    CHECK(access("guard", F_OK) == -1 && errno == ENOENT);
    return 0;
}

int main(int argc, char **argv) {
    CHECK(argc == 3 && getuid() == 1000 && getgid() == 1000);
    const char *token = argv[2], *session = "/disk/course/session.jsonl";
    char seed[64], result[64], child[64], command[160], records[256];
    snprintf(seed, sizeof seed, "seed:%s\n", token);
    snprintf(result, sizeof result, "written:%s\n", token);
    snprintf(child, sizeof child, "child:%s\n", token);
    snprintf(records, sizeof records, "{\"fixture\":\"%s\"}\n{\"step\":2}\n", token);
    CHECK(!verify("seed.txt", seed));
    char link[16];
    memset(link, '#', sizeof link);
    CHECK(readlinkat(AT_FDCWD, "seed-link", link, 3) == 3 && !memcmp(link, "see#", 4));
    CHECK(readlinkat(AT_FDCWD, "seed-link", link, sizeof link) == 8);
    CHECK(!memcmp(link, "seed.txt#", 9));
    if (!strcmp(argv[1], "write")) {
        CHECK(!security("/ram") && !security("/disk/tests"));
        int fd = open("result.txt", O_CREAT|O_EXCL|O_WRONLY, 0600);
        CHECK(fd >= 0 && write(fd, result, strlen(result)) == strlen(result));
        CHECK(!fsync(fd) && !close(fd));
        CHECK(rename("result.txt", "/ram/result.txt") == -1 && errno == EXDEV);
        snprintf(command, sizeof command, "cat seed.txt && printf 'child:%s\\n' > child.txt", token);
        pid_t pid = fork();
        CHECK(pid >= 0);
        if (!pid) {
            execl("/bin/sh", "sh", "-c", command, (char *)NULL);
            _exit(127);
        }
        int status;
        CHECK(waitpid(pid, &status, 0) == pid && status == 0);
        for (const char *p = records; *p; ) {
            size_t n = strchr(p, '\n') + 1 - p;
            fd = open(session, O_CREAT|O_WRONLY|O_APPEND, 0600);
            CHECK(fd >= 0 && write(fd, p, n) == n && !fsync(fd) && !close(fd));
            p += n;
        }
    }
    CHECK(!verify("result.txt", result) && !verify("child.txt", child));
    CHECK(!verify(session, records));
    return 0;
}
