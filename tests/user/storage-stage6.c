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

// Status flags and offset belong to the open file. FD_CLOEXEC belongs to a slot.
static int shared_file(void) {
    const int mask = O_ACCMODE | O_APPEND | O_NONBLOCK;
    int fd = open("shared", O_CREAT|O_EXCL|O_RDWR|O_NONBLOCK, 0600);
    CHECK(fd >= 0 && write(fd, "abc", 3) == 3 && lseek(fd, 0, SEEK_SET) == 0);
    int alias = fcntl(fd, F_DUPFD_CLOEXEC, 0);
    int separate = open("shared", O_RDONLY);
    CHECK(alias >= 0 && separate >= 0);
    CHECK(fcntl(alias, F_GETFD) == FD_CLOEXEC && fcntl(fd, F_GETFD) == 0);
    CHECK((fcntl(alias, F_GETFL) & mask) == (O_RDWR|O_NONBLOCK));
    struct flock lock = {.l_type=F_WRLCK, .l_whence=SEEK_SET};
    CHECK(!fcntl(fd, F_SETLK, &lock));
    lock.l_type = F_RDLCK;
    CHECK(!fcntl(fd, F_SETLK, &lock));
    pid_t owner = getpid(), pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        CHECK(!fcntl(alias, F_SETFL, O_APPEND));
        CHECK(write(fd, "d", 1) == 1);
        lock.l_type = F_WRLCK;
        CHECK(!fcntl(fd, F_GETLK, &lock) && lock.l_type == F_RDLCK && lock.l_pid == owner);
        // Both processes can now hold a read lock over the same range.
        CHECK(!fcntl(fd, F_SETLK, &lock));
        _exit(0); // The parent's descriptors stay open after the lock owner exits.
    }
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && status == 0);
    lock.l_type = F_WRLCK;
    CHECK(!fcntl(fd, F_GETLK, &lock) && lock.l_type == F_UNLCK);
    CHECK((fcntl(fd, F_GETFL) & mask) == (O_RDWR|O_APPEND));
    CHECK(lseek(alias, 0, SEEK_CUR) == 4);
    CHECK((fcntl(separate, F_GETFL) & mask) == O_RDONLY);
    CHECK(lseek(separate, 0, SEEK_CUR) == 0);
    CHECK(!fcntl(fd, F_SETFL, 0) && lseek(fd, 0, SEEK_SET) == 0);
    CHECK(fcntl(alias, F_GETFD) == FD_CLOEXEC && fcntl(fd, F_GETFD) == 0);
    CHECK(write(alias, "A", 1) == 1);
    char data[4];
    CHECK(read(separate, data, 4) == 4 && !memcmp(data, "Abcd", 4));
    CHECK(!close(alias) && !close(fd) && !close(separate) && !unlink("shared"));
    return 0;
}

static int security(const char *dir) {
    CHECK(!chdir(dir));
    CHECK(!shared_file());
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

static int permissions(void) {
    struct stat st;
    CHECK(!stat("team", &st) && st.st_uid == 1000 && st.st_gid == 1000);
    CHECK((st.st_mode & 0777) == 0640);
    if (getuid() == 1000) {
        CHECK(!access("team", R_OK|W_OK) && !verify("public", "sample"));
    } else {
        CHECK(open("team", O_WRONLY) == -1 && errno == EACCES);
        CHECK(chmod("team", 0600) == -1 && errno == EPERM);
        if (getgid() == 1000) {
            CHECK(open("public", O_RDONLY) == -1 && errno == EACCES);
        } else {
            CHECK(!verify("public", "sample"));
            CHECK(open("team", O_RDONLY) == -1 && errno == EACCES);
            CHECK(open("team-link", O_RDONLY) == -1 && errno == EACCES);
            CHECK(open("dir-link/item", O_RDONLY) == -1 && errno == EACCES);
            return 0;
        }
    }
    CHECK(!verify("team", "sample") && !verify("team-link", "sample"));
    CHECK(!verify("dir-link/item", "sample"));
    return 0;
}

static int paths(void) {
    struct stat file, link;
    CHECK(!stat("team", &file) && !stat("team-link", &link));
    CHECK(S_ISREG(link.st_mode) && link.st_ino == file.st_ino);
    CHECK(!lstat("team-link", &link) && S_ISLNK(link.st_mode));
    CHECK(!faccessat(AT_FDCWD, "new-link", F_OK, AT_SYMLINK_NOFOLLOW));
    CHECK(access("new-link", F_OK) == -1 && errno == ENOENT);
    CHECK(!verify("chain", "sample") && !verify("absolute", "sample"));
    CHECK(!verify("dir-link//./../team", "sample"));
    CHECK(open("team-link/", O_RDONLY) == -1 && errno == ENOTDIR);
    CHECK(open("team-link", O_RDONLY|O_NOFOLLOW) == -1 && errno == ELOOP);
    CHECK(open("cycle", O_RDONLY) == -1 && errno == ELOOP);
    int dir = open("dir-link/", O_DIRECTORY|O_RDONLY);
    CHECK(dir >= 0);
    char buf[8];
    CHECK(readlinkat(dir, "up", buf, sizeof buf) == 7 && !memcmp(buf, "../team", 7));
    int fd = openat(dir, "up", O_RDONLY);
    CHECK(fd >= 0 && read(fd, buf, 6) == 6 && !memcmp(buf, "sample", 6));
    CHECK(!close(fd) && !close(dir));
    return 0;
}

static int update_paths(void) {
    struct stat link;
    CHECK(!rename("dir-link/alias", "dir-link/renamed"));
    CHECK(!lstat("catalog/renamed", &link) && S_ISLNK(link.st_mode));
    CHECK(!unlink("dir-link/renamed") && !verify("catalog/item", "sample"));
    CHECK(open("new-link", O_CREAT|O_EXCL|O_WRONLY, 0600) == -1 && errno == EEXIST);
    int fd = open("new-link", O_CREAT|O_WRONLY, 0600);
    CHECK(fd >= 0 && write(fd, "new", 3) == 3 && !close(fd));
    CHECK(!verify("catalog/new", "new") && !unlink("dir-link/new"));
    CHECK(!lstat("new-link", &link) && S_ISLNK(link.st_mode));
    CHECK(stat("new-link", &link) == -1 && errno == ENOENT);
    return 0;
}

int storage_coordination(const char *dir);

int main(int argc, char **argv) {
    CHECK(argc == 3);
    if (!strcmp(argv[1], "coordination")) {
        CHECK(getuid() == 1000 && getgid() == 1000);
        CHECK(!storage_coordination("/ram") && !storage_coordination("/disk/tests"));
        return 0;
    }
    if (!strcmp(argv[1], "group") || !strcmp(argv[1], "other")) {
        int group = !strcmp(argv[1], "group");
        CHECK(getuid() == (group ? 1001u : 1002u) && getgid() == (group ? 1000u : 1002u));
        return permissions();
    }
    CHECK(getuid() == 1000 && getgid() == 1000);
    CHECK(!paths() && !permissions());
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
        CHECK(!update_paths());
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
