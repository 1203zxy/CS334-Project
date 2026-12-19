#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <sys/wait.h>
#include <unistd.h>

static int check(const char *name, int passed) {
    printf("LAB14 %s %s\n", name, passed ? "ok" : "failed");
    return !passed;
}

int main(void) {
    setvbuf(stdout, NULL, _IONBF, 0);
    int errors = 0, fds[2], status;
    struct timespec tick;
    errors += check("clock-monotonic", syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &tick) == 0 &&
                    tick.tv_nsec >= 0 && tick.tv_nsec < 1000000000L);
    errno = 0;
    errors += check("unsupported-clock", syscall(SYS_clock_gettime, CLOCK_REALTIME, &tick) == -1 &&
                    errno == ENOSYS);
    pid_t parent = getpid();
    char *page = mmap(NULL, 8192, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (page == MAP_FAILED || pipe(fds) < 0)
        return check("mmap-and-pipe-init", 0);
    page[0] = 'A';
    page[8191] = 'B';
    pid_t child = fork();
    if (child == 0) {
        close(fds[0]);
        if (getppid() != parent || getpid() == parent || page[0] != 'A' || page[8191] != 'B')
            _exit(4);
        page[0] = 'C';
        if (page[0] != 'C' || write(fds[1], "lab14-pipe", 10) != 10 || close(fds[1]))
            _exit(5);
        _exit(37);
    }
    if (child < 0) return check("fork", 0);
    close(fds[1]);
    char recv[16] = {0};
    ssize_t length = read(fds[0], recv, sizeof recv);
    errors += check("pipe-bytes", length == 10 && !memcmp(recv, "lab14-pipe", 10));
    errors += check("pipe-eof", read(fds[0], recv, sizeof recv) == 0 && close(fds[0]) == 0);
    int waited = waitpid(child, &status, 0) == child;
    errors += check("fork-and-private-map", waited && status == (37 << 8) && page[0] == 'A' && page[8191] == 'B');
    errno = 0;
    errors += check("wait-reaped", waitpid(child, &status, 0) == -1 && errno == ECHILD);
    char *args[] = {"arg0", "arg1", NULL};
    char *env[] = {"LAB14_PROBE=from-parent", NULL};
    child = fork();
    if (child == 0) {
        errno = 0;
        if (execve("no-such-lab14-program", args, env) != -1 || errno != ENOENT) _exit(2);
        puts("LAB14 exec-errno ok");
        execve("exec_leaf", args, env);
        _exit(3);
    }
    errors += check("exec-replacement-wait", child > 0 && waitpid(child, &status, 0) == child && status == (43 << 8));
    child = fork();
    if (child == 0) {
        __asm__ volatile (".word 0");
        _exit(3);
    }
    errors += check("illegal-instruction-child-only", child > 0 && waitpid(child, &status, 0) == child && WIFSIGNALED(status) && WTERMSIG(status) == SIGILL);
    return errors != 0;
}
