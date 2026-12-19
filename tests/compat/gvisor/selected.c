// SPDX-License-Identifier: Apache-2.0
// Portable harness for selected google/gvisor test/syscalls/linux assertions.
// See the fixed upstream sources and exact parameter instances in formal.json.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/futex.h>
#include <poll.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(ok) do { if (!(ok)) { fprintf(stderr, "gVisor line %d: %s, errno=%d\n", __LINE__, #ok, errno); exit(1); } } while (0)
#define ERROR(call, code) do { errno=0; CHECK((call)==-1 && errno==(code)); } while (0)
static const char self[] = "/opt/final/bin/gvisor-final";
static const char payload[] = "hello world\n";
static int file(const char *name, const char *data) {
    int fd=open(name,O_RDWR|O_CREAT|O_EXCL,0600);
    CHECK(fd>=0);
    if(data) CHECK(write(fd,data,strlen(data))==(ssize_t)strlen(data));
    CHECK(lseek(fd,0,SEEK_SET)==0);
    return fd;
}
static void read_exact(int fd, void *raw, size_t len) {
    char *out=raw;
    while(len) { ssize_t n=read(fd,out,len); CHECK(n>0); len-=n; out+=n; }
}
static void same_file(int a,int b) {
    struct stat x,y;
    CHECK(a!=b && fstat(a,&x)==0 && fstat(b,&y)==0 && x.st_dev==y.st_dev && x.st_ino==y.st_ino);
}
static int child_status(pid_t pid) {
    int status=0;
    CHECK(pid>0 && waitpid(pid,&status,0)==pid);
    return status;
}
static void exited(pid_t pid,int code) {
    int status=child_status(pid);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status)==code);
}
static void open_rw(void) {
    close(file("rw",payload));
    int fd=open("rw",O_RDWR); char c=0;
    CHECK(fd>=0&&read(fd,&c,1)==1&&c==payload[0]&&lseek(fd,0,SEEK_SET)==0&&write(fd,&c,1)==1);
}
static void empty_eof(void) {
    char buf[10]; int fd=file("empty",NULL);
    CHECK(read(fd,buf,sizeof buf)==0 && close(fd)==0);
}
static void readonly_write(void) {
    close(file("ro",NULL));
    int fd=open("ro",O_RDONLY); char buf[16]={0};
    CHECK(fd>=0);
    ERROR(write(fd,buf,sizeof buf),EBADF);
}
static void dup_offset(void) {
    int fd=file("dup",payload), copy=dup(fd); char c;
    CHECK(copy>=0); same_file(fd,copy);
    CHECK(read(copy,&c,1)==1 && c=='h' && read(fd,&c,1)==1 && c=='e');
}
static void seek(void) {
    int fd=file("seek",payload); char c;
    CHECK(lseek(fd,0,SEEK_SET)==0 && read(fd,&c,1)==1 && c==payload[0]);
    CHECK(lseek(fd,6,SEEK_SET)==6 && read(fd,&c,1)==1 && c==payload[6]);
}
static void mkdir_mask(void) {
    umask(0111); struct stat st;
    CHECK(mkdir("masked",0777)==0 && stat("masked",&st)==0 && (st.st_mode&0777)==(0777&~0111));
}
static void rename_overwrite(void) {
    close(file("first","first")); int old=file("second","second");
    CHECK(rename("first","second")==0);
    ERROR(access("first",F_OK),ENOENT);
    int replaced=open("second",O_RDONLY); char buf[8]={0};
    CHECK(replaced>=0 && read(replaced,buf,sizeof buf)==5 && !memcmp(buf,"first",5));
    CHECK(read(old,buf,sizeof buf)==6 && !memcmp(buf,"second",6));
}
static void unlink_open(void) {
    int fd=file("unlink","still-open"); CHECK(unlink("unlink")==0);
    ERROR(access("unlink",F_OK),ENOENT);
    char buf[16]; CHECK(read(fd,buf,sizeof buf)==10 && !memcmp(buf,"still-open",10) && close(fd)==0);
}
static void shrink_grow(void) {
    int fd=file("trunc","aaaaaaaaaa"); char buf[10];
    CHECK(ftruncate(fd,5)==0 && ftruncate(fd,10)==0 && lseek(fd,0,SEEK_SET)==0);
    read_exact(fd,buf,sizeof buf);
    CHECK(!memcmp(buf,"aaaaa\0\0\0\0\0",sizeof buf));
}
static void locks(void) {
    int fd=file("locks",NULL);
    struct flock lock={.l_type=F_WRLCK,.l_whence=SEEK_SET,.l_start=0,.l_len=0};
    CHECK(fcntl(fd,F_SETLK,&lock)==0);
    pid_t child=fork();
    if(child==0) { int fresh=open("locks",O_RDWR); if(fresh<0) _exit(120);
        _exit(fcntl(fresh,F_SETLK,&lock)==0?0:errno); }
    exited(child,EAGAIN);
    CHECK(close(fd)==0);
    child=fork();
    if(child==0) { int fresh=open("locks",O_RDWR); if(fresh<0) _exit(120);
        _exit(fcntl(fresh,F_SETLK,&lock)==0?0:errno); }
    exited(child,0);
}
static void private_memory(void) {
    _Atomic unsigned local=0;
    pid_t child=fork();
    if(child==0) {
        local++;
        pid_t grandchild=fork();
        if(grandchild==0) { local++; _exit(local==2?0:1); }
        exited(grandchild,0);
        _exit(local==1?0:1);
    }
    exited(child,0);
    CHECK(local==0);
}
static void wait_exit(void) {
    pid_t child=fork(); if(child==0) _exit(42);
    exited(child,42);
    ERROR(waitpid(child,NULL,0),ECHILD);
}
static void one_arg_env(void) {
    int ends[2]; CHECK(pipe(ends)==0);
    pid_t child=fork();
    if(child==0) {
        close(ends[0]); CHECK(dup2(ends[1],1)==1); close(ends[1]);
        execve(self,(char *const[]) {(char *)self,"arg",NULL},(char *const[]) {"env",NULL});
        _exit(127);
    }
    close(ends[1]); char expected[144], actual[144], extra;
    int len=snprintf(expected,sizeof expected,"%s\narg\nenv\n",self);
    read_exact(ends[0],actual,(size_t)len);
    CHECK(!memcmp(actual,expected,(size_t)len) && read(ends[0],&extra,1)==0);
    exited(child,2);
}
static void cloexec(void) {
    int fd=file("close", "bar");
    int flagged=open("close",O_RDONLY|O_CLOEXEC);
    CHECK(flagged>=0 && fcntl(flagged,F_GETFD)==FD_CLOEXEC);
    char a[16], b[16]; snprintf(a,sizeof a,"%d",flagged); snprintf(b,sizeof b,"%d",fd);
    pid_t pid=fork(); if(pid==0) { execl(self,self,"leaf-fds",a,b,(char *)NULL); _exit(127); }
    exited(pid,0);
    CHECK(fcntl(flagged,F_GETFD)==FD_CLOEXEC);
}
static void no_exec(void) {
    close(file("not-exec",NULL));
    ERROR(execve("not-exec",(char *const[]) {NULL},(char *const[]) {NULL}),EACCES);
}
static void small_map(void) {
    void *p=mmap(NULL,128,PROT_NONE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    CHECK(p!=MAP_FAILED && munmap(p,128)==0);
}
static void file_map(void) {
    static const char text[]="file contents";
    int fd=file("mapped",text);
    void *p=mmap(NULL,4096,PROT_READ,MAP_PRIVATE,fd,0);
    CHECK(p!=MAP_FAILED && !memcmp(p,text,strlen(text)) && munmap(p,4096)==0);
}
static void readonly_shared(void) {
    close(file("shared",payload));
    int fd=open("shared",O_RDONLY); CHECK(fd>=0);
    errno=0;
    CHECK(mmap(NULL,4096,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0)==MAP_FAILED && errno==EACCES);
}
static void protect(void) {
    volatile int *p=mmap(NULL,4096,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    CHECK(p!=MAP_FAILED); *p=42;
    CHECK(mprotect((void *)p,4096,PROT_READ)==0);
    pid_t child=fork(); if(child==0) { *p=13; _exit(1); }
    int status=child_status(child);
    CHECK(WIFSIGNALED(status)&&WTERMSIG(status)==SIGSEGV && *p==42);
}
static void unmap_invalid(void) {
    void *p=mmap(NULL,4096,PROT_READ,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    CHECK(p!=MAP_FAILED);
    ERROR(munmap(p,0),EINVAL);
    ERROR(munmap((char *)p+1,4096),EINVAL);
    CHECK(munmap(p,4096)==0);
}
static void uid(void) { uid_t a,b,c; CHECK(!getresuid(&a,&b,&c)&&getuid()==a&&geteuid()==b); }
static void gid(void) { gid_t a,b,c; CHECK(!getresgid(&a,&b,&c)&&getgid()==a&&getegid()==b); }
static void user_access(void) {
    close(file("perms",NULL));
    CHECK(access("perms",R_OK|W_OK)==0);
    ERROR(access("perms",X_OK),EACCES);
    CHECK(unlink("perms")==0);
}
static void relative_dir(void) {
    CHECK(mkdir("search",0700)==0 && access("search",R_OK | X_OK)==0);
    int leaf=open("search/leaf",O_CREAT|O_RDWR,0600); CHECK(leaf>=0);
    CHECK(close(leaf)==0 && chmod("search",0600)==0);
    ERROR(open("search/leaf",O_RDONLY),EACCES);
    CHECK(chmod("search",0700)==0 && unlink("search/leaf")==0 && rmdir("search")==0);
}
static void downgrade(void) {
    int fd=file("lower","0");
    CHECK(chmod("lower",0666)==0 && chmod("lower",0444)==0);
    CHECK(write(fd,"hello",5)==5&&close(fd)==0);
    ERROR(open("lower",O_RDWR),EACCES);
}
static _Atomic int word=1;
static long fw(int op,int n,const struct timespec *timeout) { return syscall(SYS_futex,&word,op|FUTEX_PRIVATE_FLAG,n,timeout,NULL,0); }
static void wrong_futex(void) { ERROR(fw(FUTEX_WAIT,2,NULL),EAGAIN); }
static long long elapsed(const struct timespec *a,const struct timespec *b) {
    return (b->tv_sec-a->tv_sec)*1000000000LL+b->tv_nsec-a->tv_nsec;
}
static void timeout_futex(void) {
    struct timespec a,b,t={.tv_sec=1};
    CHECK(clock_gettime(CLOCK_MONOTONIC,&a)==0);
    ERROR(fw(FUTEX_WAIT,1,&t),ETIMEDOUT);
    CHECK(clock_gettime(CLOCK_MONOTONIC,&b)==0 && elapsed(&a,&b)>=1000000000LL);
}
static void scheduling_delay(int milliseconds) {
    struct timespec start, now;
    CHECK(clock_gettime(CLOCK_MONOTONIC,&start)==0);
    do {
        CHECK(clock_gettime(CLOCK_MONOTONIC,&now)==0);
        if (elapsed(&start,&now) >= milliseconds*1000000LL) return;
        sched_yield();
    } while (1);
}

struct wake_round {
    int delay_ms;
    _Atomic int ready;
    _Atomic int arm;
};

static void *waiter(void *opaque) {
    struct wake_round *round = opaque;
    atomic_fetch_add(&round->ready, 1);
    while (!atomic_load(&round->arm)) sched_yield();
    if (round->delay_ms) scheduling_delay(round->delay_ms);
    const struct timespec limit = {.tv_sec=2};
    long rc = fw(FUTEX_WAIT,1,&limit);
    CHECK(rc == 0 || (rc == -1 && errno == ETIMEDOUT));
    return rc == 0 ? NULL : opaque;
}

static _Atomic int stop_load;
static void *wake_load(void *unused) {
    (void)unused;
    volatile unsigned work = 1;
    while (!atomic_load(&stop_load)) {
        for (int j=0;j<2000;j++) work = 3*work+1;
        sched_yield();
    }
    return NULL;
}

static void wake_n(int n) {
    pthread_t load;
    int loaded = getenv("COURSE_FUTEX_LOAD") != NULL;
    if (loaded) CHECK(pthread_create(&load,NULL,wake_load,NULL)==0);
    struct timespec start, now;
    CHECK(clock_gettime(CLOCK_MONOTONIC,&start)==0);
    int requested_delay = getenv("COURSE_FUTEX_DELAY") != NULL ? 200 : 0;
    for (int round=0;round<4;round++) {
        struct wake_round setup = {.delay_ms=requested_delay};
        pthread_t workers[5];
        for (int i=0;i<n;i++) CHECK(pthread_create(&workers[i],NULL,waiter,&setup)==0);
        while (atomic_load(&setup.ready)<n) {
            CHECK(clock_gettime(CLOCK_MONOTONIC,&now)==0 && elapsed(&start,&now)<12000000000LL);
            sched_yield();
        }
        atomic_store(&setup.arm,1);
        const int allowance[] = {30, 100, 260, 750};
        scheduling_delay(requested_delay+allowance[round]);
        long woken = fw(FUTEX_WAKE,n,NULL);
        CHECK(woken>=0 && woken<=n);
        int finished = 0;
        for (int i=0;i<n;i++) {
            void *out;
            CHECK(pthread_join(workers[i],&out)==0);
            finished += out == NULL;
        }
        fprintf(stderr,"TRIAL futex round=%d expected=%d woke=%ld joined=%d delay_ms=%d load=%d\n",
                round+1,n,woken,finished,requested_delay,loaded);
        CHECK(finished==woken);
        if (woken==n) {
            if (loaded) { atomic_store(&stop_load,1); CHECK(pthread_join(load,NULL)==0); }
            return;
        }
    }
    CHECK(!"no single FUTEX_WAKE woke the requested number");
}
static void wake_one(void) { wake_n(1); }
static void wake_all(void) { wake_n(5); }
static void tcp(void) {
    int s=socket(AF_INET,SOCK_STREAM,0); CHECK(s>=0);
    struct sockaddr_in addr={.sin_family=AF_INET,.sin_addr.s_addr=htonl(INADDR_LOOPBACK)};
    socklen_t n=sizeof addr;
    CHECK(bind(s,(void *)&addr,n)==0 && listen(s,5)==0 && getsockname(s,(void *)&addr,&n)==0 && addr.sin_port!=0);
    int via=socket(AF_INET,SOCK_STREAM,0); CHECK(via>=0&&connect(via,(void *)&addr,n)==0);
    int peer=accept(s,NULL,NULL); CHECK(peer>=0);
    char got[8]; int flags=fcntl(peer,F_GETFL);
    CHECK(fcntl(peer,F_SETFL,flags|O_NONBLOCK)==0);
    ERROR(read(peer,got,sizeof got),EAGAIN);
    CHECK(fcntl(peer,F_SETFL,flags)==0 && write(via,"net-data",8)==8);
    read_exact(peer,got,sizeof got); CHECK(!memcmp(got,"net-data",8) && shutdown(via,SHUT_WR)==0);
    CHECK(read(peer,got,sizeof got)==0 && close(peer)==0 && close(via)==0 && close(s)==0);
}
static void poll_ready(void) {
    int pipefds[2]; CHECK(pipe(pipefds)==0);
    char text[]="foo\n", check[sizeof text];
    CHECK(write(pipefds[1],text,sizeof text)==sizeof text);
    struct pollfd item={.fd=pipefds[0],.events=POLLIN};
    CHECK(poll(&item,1,0)==1&&(item.revents&POLLIN));
    read_exact(pipefds[0],check,sizeof check);
    CHECK(!memcmp(text,check,sizeof text));
}
static void select_poll(void) { struct timeval t={0}; CHECK(select(1,NULL,NULL,NULL,&t)==0); }
static void edge(void) {
    int ep=epoll_create1(0), fd=eventfd(0,0);
    struct epoll_event want={.events=EPOLLOUT|EPOLLET,.data.u64=0xdeab};
    struct epoll_event result[4];
    CHECK(ep>=0 && fd>=0 && epoll_ctl(ep,EPOLL_CTL_ADD,fd,&want)==0);
    CHECK(epoll_wait(ep,result,4,-1)==1 && result[0].data.u64==want.data.u64);
    CHECK(epoll_wait(ep,result,4,100)==0);
    uint64_t value=UINT64_MAX-1;
    CHECK(write(fd,&value,8)==8 && read(fd,&value,8)==8 && value==UINT64_MAX-1);
    CHECK(epoll_wait(ep,result,4,-1)==1 && result[0].data.u64==want.data.u64);
    CHECK(epoll_wait(ep,result,4,100)==0);
}

int main(int argc,char **argv,char **env) {
    if(argc==2 && !strcmp(argv[1],"arg")) {
        CHECK(env[0] && !strcmp(env[0],"env") && !env[1]);
        printf("%s\n%s\n%s\n",argv[0],argv[1],env[0]);
        return 2;
    }
    if(argc==4 && !strcmp(argv[1],"leaf-fds")) {
        int flag=atoi(argv[2]), inherited=atoi(argv[3]); char buf[3];
        ERROR(fcntl(flag,F_GETFD),EBADF);
        CHECK(read(inherited,buf,sizeof buf)==3 && !memcmp(buf,"bar",3));
        return 0;
    }
    static const struct { const char *name; void (*run)(void); } cases[]={
        {"OpenTest.ReadWrite",open_rw},{"ReadTest.EmptyFileReturnsZeroAtEOF",empty_eof},
        {"WriteTest.WriteReadOnlyFd",readonly_write},{"DupTest.Dup",dup_offset},{"LseekTest.Set",seek},
        {"MkdirTest.HonorsUmask",mkdir_mask},{"RenameTest.FileOverwritesFile",rename_overwrite},
        {"UnlinkTest.OpenFile",unlink_open},{"FixtureTruncateTest.FtruncateShrinkGrow",shrink_grow},
        {"FcntlLockTest.SetWriteLockMultiProc",locks},{"ForkTest.PrivateMemory",private_memory},
        {"WaitSpecificChildTest.NormalExit",wait_exit},{"ExecTest.OneArgOneEnv",one_arg_env},
        {"ExecTest.CloexecNormalFile",cloexec},{"ExecTest.NoExecPerm",no_exec},
        {"MMapTest.SmallMap",small_map},{"MMapFileTest.Read",file_map},
        {"MMapFileTest.WriteSharedOnReadOnlyFd",readonly_shared},{"MMapTest.MprotectReadOnlyDeath",protect},
        {"MunmapTest.ZeroLength",unmap_invalid},{"UidGidTest.Getuid",uid},{"UidGidTest.Getgid",gid},
        {"AccessTest.UsrReadWrite",user_access},{"AccessTest.RelativeDir",relative_dir},{"ChmodTest.ChmodDowngradeWritability",downgrade},
        {"PrivateAndSharedFutexTest.Wait_WrongVal",wrong_futex},{"PrivateAndSharedFutexTest.Wait_Timeout",timeout_futex},
        {"PrivateAndSharedFutexTest.Wake1",wake_one},{"PrivateAndSharedFutexTest.WakeAll",wake_all},
        {"SocketInetLoopbackTest.TCP",tcp},{"PollTest.NonBlockingEventPOLLIN",poll_ready},
        {"SelectTest.ZeroTimeout",select_poll},{"EpollTest.EdgeTriggered",edge},
    };
    if(argc==2) for(size_t i=0;i<sizeof cases/sizeof cases[0];i++) {
        if(!strcmp(argv[1],cases[i].name)) {
            cases[i].run(); printf("GVISOR-ADAPTED %s ok\n",argv[1]); return 0;
        }
    }
    return 2;
}
