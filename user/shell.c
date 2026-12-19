#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

int main(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    puts("Running Shell...");
    for (;;) {
        char line[256];
        puts("~ #");
        if (!fgets(line, sizeof line, stdin)) {
            puts("LAB14 shell EOF");
            return 0;
        }
        char *ending = strchr(line, '\n');
        if (!ending) {
            int ch;
            while ((ch = getchar()) != '\n' && ch != EOF) {}
            puts("LAB14 command too long");
            continue;
        }
        *ending = '\0';
        if (!strcmp(line, "exit")) {
            puts("LAB14 shell exit");
            return 0;
        }
        if (!line[0])
            continue;
        pid_t child = fork();
        if (child == 0) {
            execl(line, line, (char *)NULL);
            printf("LAB14 exec error %s errno=%d\n", line, errno);
            _exit(127);
        }
        int status = 0;
        if (child < 0 || waitpid(child, &status, 0) != child) {
            puts("LAB14 shell wait error");
            continue;
        }
        printf("LAB14 waited pid=%d status=%d\n", (int)child, status);
    }
}
