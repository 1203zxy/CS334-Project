// Additional static RV64 smoke checks for RamFS. No disk is attached.
#define _GNU_SOURCE
#include <fcntl.h>
#include <dirent.h>
#include <sys/uio.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { perror(#expr); return __LINE__; } } while (0)
int main(void) {
    char buf[128];
    CHECK(getuid()==1234 && getgid()==2345);
    CHECK(mkdir("child",0700)==0 && chdir("child")==0);
    CHECK(getcwd(buf,sizeof buf) && !strcmp(buf,"/tmp/work/child"));
    int fd=open("file",O_CREAT|O_RDWR,0640);
    CHECK(fd>=0 && pwrite(fd,"abc",3,2)==3);
    CHECK(pread(fd,buf,5,0)==5 && !memcmp(buf,"\0\0abc",5));
    CHECK(lseek(fd,0,SEEK_CUR)==0);
    struct iovec vec[]={{"x",1},{"y",1}};
    CHECK(writev(fd,vec,2)==2 && pread(fd,buf,5,0)==5 && !memcmp(buf,"xyabc",5));
    int ro=open("file",O_RDONLY);
    CHECK(ro>=0 && writev(ro,vec,2)==-1 && errno==EBADF && !close(ro));
    DIR *dir=opendir(".");
    CHECK(dir);
    int count=0;
    for(struct dirent *e; (e=readdir(dir)); ) count+=!strcmp(e->d_name,"file");
    CHECK(count==1 && !closedir(dir));
    struct flock lock={.l_type=F_WRLCK,.l_start=0,.l_len=10,.l_whence=SEEK_SET};
    CHECK(!fcntl(fd,F_SETLK,&lock));
    lock.l_type=F_UNLCK; lock.l_start=2; lock.l_len=4;
    CHECK(!fcntl(fd,F_SETLK,&lock));
    pid_t pid=fork();
    CHECK(pid>=0);
    if(!pid){
        lock.l_type=F_WRLCK;
        CHECK(!fcntl(fd,F_GETLK,&lock) && lock.l_type==F_UNLCK);
        lock.l_type=F_RDLCK; lock.l_start=7; lock.l_len=1;
        CHECK(!fcntl(fd,F_GETLK,&lock) && lock.l_type==F_WRLCK && lock.l_start==6 && lock.l_len==4);
        _exit(0);
    }
    int status;
    CHECK(waitpid(pid,&status,0)==pid && status==0);
    CHECK(!close(fd) && !unlink("file") && !chdir("..") && !rmdir("child"));
    return 0;
}
