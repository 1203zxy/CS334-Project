#define _GNU_SOURCE
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <pthread.h>
#include <sys/eventfd.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/sendfile.h>
#include <sys/uio.h>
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

static void vector_io(void) {
    int fd[2], on = 1, n;
    struct stat a, b;
    char data[8] = {0};
    struct iovec src[] = {{"ab", 2}, {"cd", 2}};
    struct iovec dst[] = {{data, 1}, {data+1, 3}};
    assert(pipe(fd) == 0);
    assert(!fstat(fd[0], &a) && S_ISFIFO(a.st_mode));
    assert(!fstat(fd[1], &b) && a.st_ino == b.st_ino && a.st_dev == b.st_dev);
    assert(write(fd[1], "x", 1) == 1 && readv(fd[0], dst, 2) == 1 && data[0] == 'x');
    assert(writev(fd[1], src, 2) == 4);
    assert(!ioctl(fd[0], FIONREAD, &n) && n == 4);
    assert(readv(fd[0], dst, 2) == 4 && !memcmp(data, "abcd", 4));
    close(fd[0]); close(fd[1]);

    assert(!socketpair(AF_UNIX, SOCK_STREAM, 0, fd));
    assert(!fstat(fd[0], &a) && S_ISSOCK(a.st_mode));
    assert(!ioctl(fd[0], FIONBIO, &on) && (fcntl(fd[0], F_GETFL) & O_NONBLOCK));
    assert(write(fd[1], "y", 1) == 1 && readv(fd[0], dst, 2) == 1 && data[0] == 'y');
    assert(write(fd[1], "ab", 2) == 2 && write(fd[1], "cd", 2) == 2);
    assert(!ioctl(fd[0], FIONREAD, &n) && n == 4);
    assert(readv(fd[0], dst, 2) == 4 && !memcmp(data, "abcd", 4));
    close(fd[0]); close(fd[1]);

    assert(!socketpair(AF_UNIX, SOCK_SEQPACKET, 0, fd));
    assert(writev(fd[0], src, 2) == 4 && read(fd[1], data, sizeof data) == 4);
    assert(!memcmp(data, "abcd", 4));
    assert(write(fd[0], "123456", 6) == 6 && write(fd[0], "Z", 1) == 1);
    assert(!ioctl(fd[1], FIONREAD, &n) && n == 7);
    assert(readv(fd[1], dst, 2) == 4 && !memcmp(data, "1234", 4));
    assert(read(fd[1], data, sizeof data) == 1 && data[0] == 'Z');
    close(fd[0]); close(fd[1]);
    int event = eventfd(0, 0), ep = epoll_create1(0);
    assert(!fstat(event, &a) && !(a.st_mode & S_IFMT));
    assert(!fstat(ep, &b) && !(b.st_mode & S_IFMT));
    assert(!ioctl(ep, FIONBIO, &on) && (fcntl(ep, F_GETFL) & O_NONBLOCK));
    assert(!ioctl(event, FIONBIO, &on) && (fcntl(event, F_GETFL) & O_NONBLOCK));
    close(event); close(ep);
}

static void transfer(void) {
    char buf[8];
    int pair[2], file = open("transfer.tmp", O_CREAT|O_EXCL|O_RDWR, 0600);
    assert(file >= 0 && !unlink("transfer.tmp"));
    assert(write(file, "abcdefgh", 8) == 8 && lseek(file, 0, SEEK_SET) == 0);
    assert(!socketpair(AF_UNIX, SOCK_STREAM, 0, pair));
    off_t offset = 4;
    assert(sendfile(pair[0], file, &offset, 8) == 4 && offset == 8);
    assert(read(pair[1], buf, 8) == 4 && !memcmp(buf, "efgh", 4));
    assert(lseek(file, 0, SEEK_CUR) == 0);
    assert(sendfile(pair[0], file, NULL, 4) == 4 && lseek(file, 0, SEEK_CUR) == 4);
    assert(read(pair[1], buf, 8) == 4 && !memcmp(buf, "abcd", 4));
    close(file); close(pair[0]); close(pair[1]);
}

struct waiting { int ready, fd, lock; };
static void *wait_for_io(void *arg) {
    struct waiting *w = arg;
    char c;
    assert(write(w->ready, "r", 1) == 1);
    if (w->lock) {
        struct flock l = {.l_type=F_WRLCK, .l_whence=SEEK_SET};
        assert(fcntl(w->fd, F_SETLKW, &l) == -1 && errno == EINTR);
    } else {
        assert(read(w->fd, &c, 1) == -1 && errno == EINTR);
    }
    return NULL;
}

// Parent retains the writer or record lock until its child has shut down.
static void shutdown_group(int lock) {
    int p[2], ready[2], status;
    assert(!pipe(ready) && !pipe(p));
    int fd = p[0];
    if (lock) {
        fd = open("lock.tmp", O_CREAT|O_EXCL|O_RDWR, 0600);
        assert(fd >= 0 && !unlink("lock.tmp"));
        struct flock l = {.l_type=F_WRLCK, .l_whence=SEEK_SET};
        assert(!fcntl(fd, F_SETLK, &l));
    }
    pid_t pid = fork();
    assert(pid >= 0);
    if (!pid) {
        pthread_t thread;
        struct waiting w = {ready[1], fd, lock};
        char c;
        assert(!pthread_create(&thread, NULL, wait_for_io, &w));
        assert(read(ready[0], &c, 1) == 1);
        usleep(20000);
        _exit(19);
    }
    assert(waitpid(pid, &status, 0) == pid && WIFEXITED(status) && WEXITSTATUS(status) == 19);
    if (lock) close(fd);
    close(p[0]); close(p[1]); close(ready[0]); close(ready[1]);
}

int main(void) {
    vector_io();
    transfer();
    shutdown_group(0);
    shutdown_group(1);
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
