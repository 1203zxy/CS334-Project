#define _GNU_SOURCE
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

static volatile sig_atomic_t child;
static int notify_fd;

static void on_exit_child(int signal, siginfo_t *info, void *ctx) {
    int saved = errno;
    if (signal == SIGCHLD && info->si_code == CLD_EXITED && info->si_status == 37) {
        child = info->si_pid;
        if (write(notify_fd, "!", 1) != 1) child = -1;
    }
    errno = saved;
}

int main(void) {
    int pair[2], pipefd[2], status;
    char buf[16];
    int nullfd = open("/dev/null", O_RDWR);
    assert(nullfd >= 0 && write(nullfd, "x", 1) == 1 && read(nullfd, buf, 1) == 0);
    close(nullfd);

    assert(socketpair(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0, pair) == 0);
    assert(fcntl(pair[0], F_GETFD) == FD_CLOEXEC);
    assert(send(pair[0], "first", 5, MSG_NOSIGNAL) == 5);
    assert(write(pair[0], "next", 4) == 4);
    assert(recv(pair[1], buf, 3, MSG_PEEK) == 3 && !memcmp(buf, "fir", 3));
    assert(read(pair[1], buf, 2) == 2 && !memcmp(buf, "fi", 2));
    assert(read(pair[1], buf, sizeof buf) == 4 && !memcmp(buf, "next", 4));
    close(pair[0]);
    assert(read(pair[1], buf, 1) == 0);
    close(pair[1]);

    assert(pipe2(pipefd, O_NONBLOCK | O_CLOEXEC) == 0);
    assert(read(pipefd[0], buf, 1) == -1 && errno == EAGAIN);
    assert(fcntl(pipefd[1], F_SETFL, 0) == 0);
    assert((fcntl(pipefd[0], F_GETFL) & O_NONBLOCK) != 0);
    assert(socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0, pair) == 0);
    notify_fd = pair[1];
    int ep = epoll_create1(0);
    struct epoll_event event = {.events = EPOLLIN | EPOLLET};
    assert(epoll_ctl(ep, EPOLL_CTL_ADD, pair[0], &event) == 0);
    struct sigaction sa = {.sa_sigaction = on_exit_child, .sa_flags = SA_SIGINFO};
    assert(sigaction(SIGCHLD, &sa, NULL) == 0);
    pid_t pid = fork();
    assert(pid >= 0);
    if (!pid) {
        assert(setpgid(0, 0) == 0 && getpgrp() == getpid());
        assert(write(pipefd[1], "child", 5) == 5);
        _exit(37);
    }
    close(pipefd[1]);
    int n;
    do { n = epoll_wait(ep, &event, 1, 3000); } while (n < 0 && errno == EINTR);
    assert(n == 1 && child == pid && read(pair[0], buf, 1) == 1 && *buf == '!');
    assert(waitpid(pid, &status, 0) == pid && WEXITSTATUS(status) == 37);
    assert(read(pipefd[0], buf, sizeof buf) == 5 && !memcmp(buf, "child", 5));
    assert(read(pipefd[0], buf, 1) == 0);
    puts("ipc ok");
}
