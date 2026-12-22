/* Run in both boxes of a split session. Prints one `name result` line per check: which fds this process holds
 * and what they are. The test decides what is expected. */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void open_fds(void) {
    DIR *dir = opendir("/proc/self/fd");
    int listing = dirfd(dir), fds[64], count = 0;
    for (struct dirent *e; (e = readdir(dir)) != NULL;) {
        int fd = atoi(e->d_name);
        if (e->d_name[0] != '.' && fd != listing && count < 64) fds[count++] = fd;
    }
    closedir(dir);
    for (int i = 1; i < count; i++)
        for (int j = i; j > 0 && fds[j - 1] > fds[j]; j--) { int t = fds[j]; fds[j] = fds[j - 1]; fds[j - 1] = t; }
    printf("fds");
    for (int i = 0; i < count; i++) printf(" %d", fds[i]);
    printf("\n");
}

/* What fd points at, as /proc shows it: `pipe:[inode]` for a pipe, so two boxes can be compared. */
static void print_target(int fd) {
    char path[32], target[256] = {0};
    snprintf(path, sizeof path, "/proc/self/fd/%d", fd);
    if (readlink(path, target, sizeof target - 1) < 0) strcpy(target, "unreadable");
    printf("fd%d_target %s\n", fd, target);
}

static void print_nonblock(int fd) {
    printf("fd%d_nonblock %s\n", fd, (fcntl(fd, F_GETFL) & O_NONBLOCK) ? "yes" : "no");
}

int main(void) {
    open_fds();
    for (int fd = 3; fd <= 5; fd++) print_target(fd);
    print_nonblock(3);
    print_nonblock(4);
    fflush(stdout);
    pid_t child = fork();
    if (child == 0) _exit(0);
    printf("fork %s\n", child > 0 ? "ok" : strerrorname_np(errno));
    return 0;
}
