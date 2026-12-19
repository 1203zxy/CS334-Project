#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

int main(void) {
    const char expected[] = "Hello, Ext2!";
    char bytes[sizeof(expected)];
    int fd = open("/ext2/hello_ext2.txt", O_RDONLY);
    if (fd < 0) { perror("open Ext2 sample"); return 1; }
    ssize_t length = read(fd, bytes, sizeof bytes);
    if (length != sizeof expected - 1 || memcmp(bytes, expected, sizeof expected - 1) ||
        read(fd, bytes, sizeof bytes) != 0 || close(fd)) return 2;
    puts("LAB14 ext2 hello ok");
    return 0;
}
