// SPDX-License-Identifier: MPL-2.0
#define _GNU_SOURCE
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/futex.h>
#include <netinet/in.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static long long now_ns(void) {
    struct timespec t;
    assert(clock_gettime(CLOCK_MONOTONIC, &t) == 0);
    return t.tv_sec * 1000000000LL + t.tv_nsec;
}

static void lifecycle(void) {
    int s[2];
    char c;
    assert(socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, s) == 0);
    int copy = dup(s[0]);
    assert(copy >= 0 && fcntl(copy, F_GETFD) == 0);
    assert(fcntl(s[0], F_GETFD) == FD_CLOEXEC);
    assert(fcntl(copy, F_SETFL, O_NONBLOCK) == 0);
    assert(fcntl(s[0], F_GETFL) & O_NONBLOCK);
    assert(close(s[0]) == 0);
    assert(read(s[0], &c, 1) == -1 && errno == EBADF);
    assert(read(copy, &c, 1) == -1 && errno == EAGAIN);
    assert(write(copy, "x", 1) == 1 && close(copy) == 0);
    assert(read(s[1], &c, 1) == 1 && c == 'x');
    assert(read(s[1], &c, 1) == 0);
    errno = 0;
    assert(send(s[1], "y", 1, MSG_NOSIGNAL) == -1);
    assert(errno == EPIPE || errno == EPERM);
    assert(close(s[1]) == 0);
}

static void backpressure(void) {
    int s[2];
    char data[4096], out[4096];
    memset(data, 42, sizeof data);
    assert(socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0, s) == 0);
    size_t pending = 0;
    for (;;) {
        ssize_t n = write(s[0], data, sizeof data);
        if (n < 0) {
            assert(errno == EAGAIN && pending > 0);
            break;
        }
        assert(n > 0);
        pending += n;
        assert(pending <= 8 * 1024 * 1024);
    }
    while (pending) {
        ssize_t n = read(s[1], out, sizeof out);
        assert(n > 0 && (size_t)n <= pending && !memcmp(data, out, n));
        pending -= n;
    }
    assert(write(s[0], "z", 1) == 1);
    assert(read(s[1], out, 1) == 1 && out[0] == 'z');
    assert(close(s[0]) == 0 && close(s[1]) == 0);
}

static void invalid_inputs(void) {
    errno = 0;
    assert(socket(AF_INET, SOCK_STREAM | (1 << 30), 0) == -1 && errno == EINVAL);
    errno = 0;
    assert(socket(AF_INET, 99, 0) == -1 && errno == EINVAL);
    errno = 0;
    assert(socket(AF_INET, SOCK_STREAM, 99) == -1 && errno == EPROTONOSUPPORT);
    errno = 0;
    assert(socketpair(AF_UNIX, SOCK_STREAM | (1 << 30), 0, (int[2]){0}) == -1
           && errno == EINVAL);
    errno = 0;
    assert(epoll_create1(1) == -1 && errno == EINVAL);
    errno = 0;
    assert(eventfd(0, 0x40000000) == -1 && errno == EINVAL);

    int pair[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    errno = 0;
    assert(shutdown(pair[0], 3) == -1 && errno == EINVAL);
    close(pair[0]);
    close(pair[1]);

    int listener = socket(AF_INET, SOCK_STREAM, 0);
    assert(listener >= 0 && listen(listener, 1) == 0);
    errno = 0;
    assert(accept4(listener, NULL, NULL, 1) == -1 && errno == EINVAL);
    close(listener);

    int ep = epoll_create1(0);
    struct epoll_event event;
    assert(ep >= 0);
    errno = 0;
    assert(epoll_wait(ep, &event, 0, 0) == -1 && errno == EINVAL);
    errno = 0;
    assert(epoll_ctl(ep, 99, ep, &event) == -1 && errno == EINVAL);
    close(ep);

    int efd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
    uint64_t maximum = UINT64_MAX - 1, one = 1, output = 0;
    assert(efd >= 0 && write(efd, &maximum, 8) == 8);
    errno = 0;
    assert(write(efd, &one, 8) == -1 && errno == EAGAIN);
    assert(read(efd, &output, 8) == 8 && output == maximum);
    assert(write(efd, &one, 8) == 8 && read(efd, &output, 8) == 8 && output == one);
    assert(close(efd) == 0);
}

static void pointer_safety(void) {
    char *bad = (char *)0x1000;
    char value = 0;
    int pipefd[2], pair[2];

    assert(pipe(pipefd) == 0);
    errno = 0;
    assert(write(pipefd[1], bad, 1) == -1 && errno == EFAULT);
    assert(write(pipefd[1], "p", 1) == 1);
    errno = 0;
    assert(read(pipefd[0], bad, 1) == -1 && errno == EFAULT);
    assert(read(pipefd[0], &value, 1) == 1 && value == 'p');
    assert(close(pipefd[0]) == 0 && close(pipefd[1]) == 0);

    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    errno = 0;
    assert(send(pair[0], bad, 1, MSG_NOSIGNAL) == -1 && errno == EFAULT);
    assert(send(pair[0], "q", 1, 0) == 1);
    errno = 0;
    assert(recv(pair[1], bad, 1, 0) == -1 && errno == EFAULT);
    assert(recv(pair[1], &value, 1, 0) == 1 && value == 'q');
    assert(close(pair[0]) == 0 && close(pair[1]) == 0);

    int unconnected = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, 0);
    assert(unconnected >= 0);
    errno = 0;
    assert(getsockname(unconnected, (struct sockaddr *)bad, (socklen_t *)bad) == -1
           && errno == EFAULT);
    struct sockaddr_in short_addr = {.sin_family = AF_INET};
    errno = 0;
    assert(connect(unconnected, (struct sockaddr *)&short_addr, 8) == -1
           && errno == EINVAL);
    assert(close(unconnected) == 0);
}

static void futex_bounds(void) {
    uint32_t word = 0;
    struct timespec timeout = {.tv_sec = 0, .tv_nsec = 20 * 1000 * 1000};
    errno = 0;
    assert(syscall(SYS_futex, &word, FUTEX_WAIT_PRIVATE, 1, &timeout, NULL, 0) == -1
           && errno == EAGAIN);
    errno = 0;
    assert(syscall(SYS_futex, (char *)&word + 1, FUTEX_WAIT_PRIVATE, 0, NULL, NULL, 0) == -1
           && errno == EINVAL);
    long long start = now_ns();
    errno = 0;
    assert(syscall(SYS_futex, &word, FUTEX_WAIT_PRIVATE, 0, &timeout, NULL, 0) == -1
           && errno == ETIMEDOUT);
    long long elapsed = now_ns() - start;
    assert(elapsed >= 19000000 && elapsed < 2000000000LL);
}

struct channel { int fd[2]; unsigned char tag; };

static void *produce(void *arg) {
    struct channel *ch = arg;
    for (int i = 0; i < 128; ++i) {
        unsigned char msg[] = {ch->tag, i};
        assert(write(ch->fd[0], msg, sizeof msg) == 2);
    }
    assert(close(ch->fd[0]) == 0);
    return NULL;
}

static void parallel(void) {
    struct channel ch[2];
    pthread_t threads[2];
    for (int j = 0; j < 2; ++j) {
        ch[j].tag = 10 + j;
        assert(socketpair(AF_UNIX, SOCK_SEQPACKET, 0, ch[j].fd) == 0);
        assert(pthread_create(&threads[j], NULL, produce, &ch[j]) == 0);
    }
    unsigned char msg[3];
    for (int i = 0; i < 128; ++i)
        for (int j = 0; j < 2; ++j) {
            assert(read(ch[j].fd[1], msg, sizeof msg) == 2);
            assert(msg[0] == ch[j].tag && msg[1] == i);
        }
    for (int j = 0; j < 2; ++j) {
        assert(read(ch[j].fd[1], msg, sizeof msg) == 0);
        assert(pthread_join(threads[j], NULL) == 0);
        assert(close(ch[j].fd[1]) == 0);
    }
}

struct blocked_writer {
    int fd;
    int error;
};

static void *fill_and_block(void *arg) {
    struct blocked_writer *writer = arg;
    char data[8192];
    memset(data, 'q', sizeof data);
    for (size_t total = 0; total < 1U << 20;) {
        ssize_t n = send(writer->fd, data, sizeof data, MSG_NOSIGNAL);
        if (n > 0) {
            total += (size_t)n;
            continue;
        }
        assert(n == -1);
        writer->error = errno;
        return NULL;
    }
    return NULL;
}

static void close_wakes_writer(void) {
    int pair[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    struct blocked_writer writer = {.fd = pair[0]};
    pthread_t thread;
    assert(pthread_create(&thread, NULL, fill_and_block, &writer) == 0);
    struct timespec pause = {.tv_sec = 0, .tv_nsec = 50 * 1000 * 1000};
    assert(nanosleep(&pause, NULL) == 0);
    assert(close(pair[1]) == 0);
    assert(pthread_join(thread, NULL) == 0);
    assert(writer.error == EPIPE || writer.error == ECONNRESET || writer.error == EPERM);
    assert(close(pair[0]) == 0);
}

int main(void) {
    invalid_inputs();
    pointer_safety();
    futex_bounds();
    int ep = epoll_create1(EPOLL_CLOEXEC);
    struct epoll_event event;
    assert(ep >= 0);
    long long start = now_ns();
    assert(epoll_wait(ep, &event, 1, 20) == 0);
    long long elapsed = now_ns() - start;
    assert(elapsed >= 19000000 && elapsed < 2000000000LL);
    assert(close(ep) == 0);
    for (int i = 0; i < 32; ++i)
        lifecycle();
    backpressure();
    close_wakes_writer();
    parallel();
    puts("c9 ok");
}
