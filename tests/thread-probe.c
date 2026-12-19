// SPDX-License-Identifier: MPL-2.0
// Independent user workload. An actual pthread runs each worker function.
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <unistd.h>

static _Thread_local uint64_t personal = 0x9c17;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t ready = PTHREAD_COND_INITIALIZER;
static unsigned arrived;
static int released;
static _Atomic uint64_t total;

struct worker {
    uint64_t seed;
    uintptr_t tls;
    uint64_t answer;
    long tid;
    int failed;
};

static uint64_t workload(uint64_t value) {
    for (unsigned round = 0; round < 20000; ++round)
        value = ((value ^ (value >> 27)) * UINT64_C(0x2545f4914f6cdd1d)) + round;
    return value;
}

static void *run(void *argument) {
    struct worker *worker = argument;
    worker->failed = personal != 0x9c17;
    personal = worker->seed;
    worker->tls = (uintptr_t)&personal;
    worker->tid = syscall(SYS_gettid);
    if (pthread_mutex_lock(&lock) != 0)
        abort();
    ++arrived;
    if (pthread_cond_broadcast(&ready) != 0)
        abort();
    while (!released)
        if (pthread_cond_wait(&ready, &lock) != 0)
            abort();
    if (pthread_mutex_unlock(&lock) != 0)
        abort();
    worker->failed |= personal != worker->seed;
    worker->answer = workload(personal);
    atomic_fetch_add(&total, worker->answer);
    return worker;
}

int main(int argc, char **argv) {
    char *end;
    if (argc != 2)
        return 2;
    errno = 0;
    uint64_t seed = strtoull(argv[1], &end, 16);
    if (errno || end == argv[1] || *end)
        return 2;
    struct worker jobs[] = {{.seed = seed}, {.seed = seed ^ UINT64_MAX}};
    pthread_t threads[2];
    for (unsigned i = 0; i < 2; ++i)
        if (pthread_create(&threads[i], NULL, run, &jobs[i]) != 0)
            return 3;
    if (pthread_mutex_lock(&lock) != 0)
        return 4;
    while (arrived < 2)
        if (pthread_cond_wait(&ready, &lock) != 0)
            return 4;
    released = 1;
    if (pthread_cond_broadcast(&ready) != 0 || pthread_mutex_unlock(&lock) != 0)
        return 4;
    for (unsigned i = 0; i < 2; ++i) {
        void *returned;
        if (pthread_join(threads[i], &returned) != 0 || returned != &jobs[i]
            || jobs[i].failed || jobs[i].answer != workload(jobs[i].seed))
            return 5;
    }
    if (personal != 0x9c17 || jobs[0].tls == jobs[1].tls
        || jobs[0].tls == (uintptr_t)&personal || jobs[1].tls == (uintptr_t)&personal
        || jobs[0].tid <= 0 || jobs[1].tid <= 0 || jobs[0].tid == jobs[1].tid
        || jobs[0].tid == syscall(SYS_gettid) || jobs[1].tid == syscall(SYS_gettid)
        || atomic_load(&total) != jobs[0].answer + jobs[1].answer)
        return 6;
    printf("threads:%016" PRIx64 ":%016" PRIx64 ":%ld:%ld\n",
           seed, atomic_load(&total), jobs[0].tid, jobs[1].tid);
    return 0;
}
