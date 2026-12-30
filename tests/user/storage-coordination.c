// SPDX-License-Identifier: MPL-2.0
// Two ordinary producer threads and a parent/child record-lock handoff.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    dprintf(2, "coordination:%d: %s (errno=%d)\n", __LINE__, #expr, errno); \
    return 1; \
} } while (0)

static int handoff(int fd) {
    int ready[2], status;
    struct flock lock = {.l_type=F_WRLCK, .l_whence=SEEK_SET, .l_len=1};
    CHECK(!pipe(ready) && !fcntl(fd, F_SETLK, &lock));
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        CHECK(!close(ready[0]));
        CHECK(fcntl(fd, F_SETLK, &lock) == -1 && (errno == EAGAIN || errno == EACCES));
        CHECK(write(ready[1], "r", 1) == 1);
        CHECK(!fcntl(fd, F_SETLKW, &lock));
        CHECK(pwrite(fd, "c", 1, 0) == 1);
        _exit(0);
    }
    char byte;
    CHECK(!close(ready[1]) && read(ready[0], &byte, 1) == 1 && byte == 'r');
    CHECK(!close(ready[0]));
    // Give the child a chance to wait. No assertion depends on elapsed time.
    usleep(10000);
    lock.l_type = F_UNLCK;
    CHECK(!fcntl(fd, F_SETLK, &lock));
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    CHECK(pread(fd, &byte, 1, 0) == 1 && byte == 'c');
    lock.l_type = F_WRLCK;
    CHECK(!fcntl(fd, F_GETLK, &lock) && lock.l_type == F_UNLCK);
    CHECK(!ftruncate(fd, 0) && lseek(fd, 0, SEEK_CUR) == 0);
    return 0;
}

enum { RECORDS = 8 };
struct worker {
    int fd;
    unsigned char id;
    const char *tmp, *done;
    pthread_barrier_t *start;
};

static int produce(struct worker *w) {
    int rc = pthread_barrier_wait(w->start);
    CHECK(rc == 0 || rc == PTHREAD_BARRIER_SERIAL_THREAD);
    for (unsigned char i = 0; i < RECORDS; i++) {
        unsigned char record[] = {w->id, i};
        CHECK(write(w->fd, record, sizeof record) == sizeof record);
        // Independent names in the same directory. Verify each published file.
        int tmp = open(w->tmp, O_CREAT|O_EXCL|O_WRONLY, 0600);
        CHECK(tmp >= 0 && write(tmp, &i, 1) == 1 && !close(tmp));
        CHECK(!rename(w->tmp, w->done));
        int done = open(w->done, O_RDONLY);
        unsigned char value;
        CHECK(done >= 0 && read(done, &value, 1) == 1 && value == i);
        CHECK(!close(done) && !unlink(w->done));
    }
    return 0;
}

static void *run(void *arg) {
    return produce(arg) ? arg : NULL;
}

int storage_coordination(const char *dir) {
    CHECK(!chdir(dir) && !mkdir("coord", 0700) && !chdir("coord"));
    int fd = open("records", O_CREAT|O_EXCL|O_RDWR, 0600);
    CHECK(fd >= 0 && !handoff(fd));
    pthread_barrier_t start;
    CHECK(!pthread_barrier_init(&start, NULL, 2));
    struct worker workers[] = {{fd, 0, "a.tmp", "a", &start},
                               {dup(fd), 1, "b.tmp", "b", &start}};
    CHECK(workers[1].fd >= 0);
    pthread_t threads[2];
    for (int i = 0; i < 2; i++)
        CHECK(!pthread_create(&threads[i], NULL, run, &workers[i]));
    for (int i = 0; i < 2; i++) {
        void *result;
        CHECK(!pthread_join(threads[i], &result) && result == NULL);
    }
    CHECK(!pthread_barrier_destroy(&start));
    unsigned char data[2 * RECORDS][2], next[2] = {0};
    CHECK(lseek(fd, 0, SEEK_CUR) == sizeof data);
    CHECK(pread(fd, data, sizeof data, 0) == sizeof data);
    for (int i = 0; i < 2 * RECORDS; i++) {
        unsigned id = data[i][0];
        CHECK(id < 2 && data[i][1] == next[id]);
        next[id]++;
    }
    CHECK(next[0] == RECORDS && next[1] == RECORDS);
    CHECK(!close(workers[1].fd) && !close(fd) && !unlink("records"));
    CHECK(!chdir("..") && !rmdir("coord"));
    printf("%s: lock handoff, shared offset and 16 directory updates passed\n", dir);
    return 0;
}
