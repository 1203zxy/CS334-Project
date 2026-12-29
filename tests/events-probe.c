// Supplemental RV64 regression for the readiness APIs. Run with tests/events_probe.py.
#define _GNU_SOURCE
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/select.h>
#include <unistd.h>

static void *signal_event(void *arg) {
    usleep(30000);
    assert(eventfd_write(*(int *)arg, 7) == 0);
    return NULL;
}

int main(void) {
    int ep = epoll_create1(EPOLL_CLOEXEC);
    int fd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC | EFD_SEMAPHORE);
    assert(ep >= 0 && fd >= 0);
    assert(fcntl(ep, F_GETFD) == FD_CLOEXEC && fcntl(fd, F_GETFD) == FD_CLOEXEC);
    eventfd_t v;
    assert(eventfd_read(fd, &v) == -1 && errno == EAGAIN);
    assert(eventfd_write(fd, UINT64_MAX) == -1 && errno == EINVAL);

    struct epoll_event watch = {.events = EPOLLIN, .data.u64 = UINT64_C(0x123456789abcdef0)};
    struct epoll_event got;
    assert(epoll_ctl(ep, EPOLL_CTL_ADD, fd, &watch) == 0);
    assert(epoll_ctl(ep, EPOLL_CTL_ADD, fd, &watch) == -1 && errno == EEXIST);
    assert(eventfd_write(fd, 2) == 0);
    for (int i = 0; i < 2; i++) {
        assert(epoll_wait(ep, &got, 1, 0) == 1 && got.data.u64 == watch.data.u64);
        assert(eventfd_read(fd, &v) == 0 && v == 1);
    }
    assert(epoll_wait(ep, &got, 1, 10) == 0);
    watch.events |= EPOLLONESHOT;
    assert(epoll_ctl(ep, EPOLL_CTL_MOD, fd, &watch) == 0);
    assert(eventfd_write(fd, 1) == 0);
    assert(epoll_wait(ep, &got, 1, 0) == 1);
    assert(epoll_wait(ep, &got, 1, 0) == 0);
    assert(epoll_ctl(ep, EPOLL_CTL_MOD, fd, &watch) == 0);
    assert(epoll_wait(ep, &got, 1, 0) == 1);
    assert(epoll_ctl(ep, EPOLL_CTL_DEL, fd, NULL) == 0);
    assert(epoll_wait(ep, &got, 1, 0) == 0);
    assert(close(fd) == 0);

    int p[2];
    assert(pipe(p) == 0);
    watch.events = EPOLLIN | EPOLLET;
    assert(epoll_ctl(ep, EPOLL_CTL_ADD, p[0], &watch) == 0);
    for (int i = 0; i < 2; ++i) {
        char byte;
        assert(write(p[1], "a", 1) == 1);
        fd_set rd, wr;
        FD_ZERO(&rd);
        FD_ZERO(&wr);
        FD_SET(p[0], &rd);
        FD_SET(p[1], &wr);
        struct timeval zero = {0};
        assert(select(p[1]+1, &rd, &wr, NULL, &zero) == 2);
        assert(FD_ISSET(p[0], &rd) && FD_ISSET(p[1], &wr));
        assert(epoll_wait(ep, &got, 1, 0) == 1 && got.events == EPOLLIN);
        assert(epoll_wait(ep, &got, 1, 0) == 0);
        assert(read(p[0], &byte, 1) == 1 && byte == 'a');
    }
    assert(close(p[1]) == 0);
    assert(epoll_wait(ep, &got, 1, 0) == 1 && (got.events & EPOLLHUP));
    assert(close(p[0]) == 0);
    fd = eventfd(1, 0);
    assert(fd == p[0] && epoll_wait(ep, &got, 1, 0) == 0);
    assert(eventfd_read(fd, &v) == 0 && v == 1);
    pthread_t t;
    assert(pthread_create(&t, NULL, signal_event, &fd) == 0);
    struct pollfd item = {.fd = fd, .events = POLLIN};
    assert(poll(&item, 1, 1000) == 1 && item.revents == POLLIN);
    assert(eventfd_read(fd, &v) == 0 && v == 7);
    assert(pthread_join(t, NULL) == 0);
    assert(pthread_create(&t, NULL, signal_event, &fd) == 0);
    assert(eventfd_read(fd, &v) == 0 && v == 7);
    assert(pthread_join(t, NULL) == 0);
    assert(close(fd) == 0 && close(ep) == 0);
    puts("events ok");
    return 0;
}
