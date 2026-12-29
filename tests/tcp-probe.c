// RV64 guest for tcp_probe.py. Exercise both directions of the private TAP.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <sys/epoll.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <unistd.h>

static struct sockaddr_in endpoint(const char *ip, int port) {
    struct sockaddr_in addr = {.sin_family = AF_INET, .sin_port = htons(port)};
    assert(inet_pton(AF_INET, ip, &addr.sin_addr) == 1);
    return addr;
}

static void dial(struct sockaddr_in addr, int expected) {
    int fd = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, IPPROTO_TCP);
    assert(fd >= 0);
    assert(connect(fd, (void *)&addr, sizeof(addr)) < 0 && errno == EINPROGRESS);
    struct pollfd item = {.fd = fd, .events = POLLOUT};
    assert(poll(&item, 1, 5000) == 1 && (item.revents & POLLOUT));
    int error = -1;
    socklen_t len = sizeof(error);
    assert(getsockopt(fd, SOL_SOCKET, SO_ERROR, &error, &len) == 0 && error == expected);
    if (!error) {
        int zero = 0;
        assert(ioctl(fd, FIONBIO, &zero) == 0);
        assert(!(fcntl(fd, F_GETFL) & O_NONBLOCK));
        char buf[4];
        struct iovec parts[] = {{"op", 2}, {"en", 2}};
        struct msghdr msg = {.msg_iov = parts, .msg_iovlen = 2};
        assert(sendmsg(fd, &msg, MSG_NOSIGNAL) == 4);
        assert(recv(fd, buf, sizeof(buf), MSG_PEEK) > 0 && buf[0] == '!');
        int available = 0;
        assert(ioctl(fd, FIONREAD, &available) == 0 && available == 1);
        struct iovec reply = {buf, 1};
        struct msghdr response = {.msg_iov = &reply, .msg_iovlen = 1};
        assert(recvmsg(fd, &response, 0) == 1 && buf[0] == '!');
    }
    assert(close(fd) == 0);
}

int main(void) {
    dial(endpoint("127.0.0.1", 9091), ECONNREFUSED);
    int listener = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0);
    struct sockaddr_in local = endpoint("192.0.2.2", 9090);
    assert(bind(listener, (void *)&local, sizeof(local)) == 0 && listen(listener, 8) == 0);
    assert(accept(listener, NULL, NULL) < 0 && errno == EAGAIN);
    int ep = epoll_create1(0);
    struct epoll_event watch = {.events = EPOLLIN, .data.fd = listener};
    assert(epoll_ctl(ep, EPOLL_CTL_ADD, listener, &watch) == 0);
    dial(endpoint("192.0.2.1", 9091), 0);
    int peers[4];
    for (int i = 0; i < 4; ++i) {
        struct epoll_event got;
        assert(epoll_wait(ep, &got, 1, 5000) == 1 && got.data.fd == listener);
        struct sockaddr_in peer;
        socklen_t size = sizeof(peer);
        peers[i] = accept4(listener, (void *)&peer, &size, SOCK_CLOEXEC);
        assert(peers[i] >= 0 && fcntl(peers[i], F_GETFD) == FD_CLOEXEC);
        assert(size == sizeof(peer) && peer.sin_addr.s_addr == inet_addr("192.0.2.1"));
    }
    for (int i = 0; i < 4; ++i) {
        int fd = peers[i];
        char buf[4096];
        ssize_t n;
        while ((n = read(fd, buf, sizeof(buf))) > 0) {
            for (ssize_t off = 0; off < n;) {
                ssize_t out = write(fd, buf + off, n - off);
                assert(out > 0);
                off += out;
            }
        }
        assert(n == 0 && shutdown(fd, SHUT_WR) == 0 && close(fd) == 0);
    }
    assert(close(listener) == 0 && close(ep) == 0);
    puts("tcp ok");
    return 0;
}
