// SPDX-License-Identifier: MPL-2.0
#include <gnu/libc-version.h>
#include <stdio.h>

int main(void) {
    printf("REFERENCE glibc=%s\n", gnu_get_libc_version());
    return 0;
}
