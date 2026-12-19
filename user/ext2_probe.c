#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <unistd.h>

int main(void) {
    const char *name = "/ext2/fixtures/bytes.txt";
    unsigned char bytes[733];
    int fd = open(name, O_RDONLY);
    if (fd < 0) return 1;
    size_t offset = 0;
    ssize_t count;
    while ((count = read(fd, bytes, sizeof bytes)) > 0) {
        for (ssize_t i = 0; i < count; ++i, ++offset)
            if (bytes[i] != (offset * 29 + 17) % 251) return 2;
    }
    if (offset != 9329 || count != 0 || read(fd, bytes, 1) != 0 || close(fd)) return 3;
    errno = 0;
    if (open(name, O_WRONLY) != -1 || errno != EROFS) return 4;
    puts("LAB14 ext2 bytes=9329 eof=ok readonly=ok");
    return 0;
}
