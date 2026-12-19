#include <stdlib.h>
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv) {
    const char *value = getenv("LAB14_PROBE");
    if (argc != 2 || strcmp(argv[0], "arg0") || strcmp(argv[1], "arg1") ||
        !value || strcmp(value, "from-parent")) return 4;
    puts("LAB14 exec-argv-env ok");
    return 43;
}
