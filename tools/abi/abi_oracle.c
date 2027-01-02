#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/stat.h>
#include <sys/utsname.h>
#include <time.h>
#include <unistd.h>

int main(void) {
    struct utsname u;
    if (uname(&u) == 0) {
        printf("uname.machine=%s\n", u.machine);
    }
    printf("getpid.ok=%d\n", getpid() > 0 ? 1 : 0);

    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) == 0) {
        printf("clock_gettime.monotonic=%d\n", ts.tv_sec >= 0 ? 1 : 0);
    }

    int fds[2] = {-1, -1};
    if (pipe2(fds, O_CLOEXEC | O_NONBLOCK) == 0) {
        const char msg[] = "ok";
        ssize_t w = write(fds[1], msg, 2);
        char buf[4] = {0};
        ssize_t r = read(fds[0], buf, 2);
        printf("pipe2.roundtrip=%d\n", (w == 2 && r == 2 && buf[0] == 'o' && buf[1] == 'k') ? 1 : 0);
        close(fds[0]);
        close(fds[1]);
    }

    printf("sizeof.stat=%zu\n", sizeof(struct stat));
    printf("sizeof.utsname=%zu\n", sizeof(struct utsname));
    return 0;
}
