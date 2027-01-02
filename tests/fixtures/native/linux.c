// Calls of the kernel through the C library: files, folders, mappings, pipes, waiting, sockets.
#define _GNU_SOURCE
#include <ifaddrs.h>
#include <net/if.h>
#include <arpa/inet.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <fenv.h>
#include <limits.h>
#include <netinet/in.h>
#include <poll.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/timerfd.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <sys/utsname.h>
#include <time.h>
#include <unistd.h>

#if defined(__aarch64__)
#define MACHINE "aarch64"
#elif defined(__x86_64__)
#define MACHINE "x86_64"
#else
#define MACHINE "armv8l"
#endif

#define CHECK(x) do { if (!(x)) { printf("line %d: %s: %s\n", __LINE__, #x, strerror(errno)); return 1; } } while (0)

static void *echo(void *arg) {
    int l = *(int *)arg;
    int c = accept4(l, NULL, NULL, SOCK_CLOEXEC);
    char b[100];
    ssize_t n;
    while ((n = read(c, b, sizeof b)) > 0) write(c, b, (size_t)n);
    close(c);
    return NULL;
}

static int names(const struct dirent *e) { return e->d_name[0] != '.'; }

int main(void) {
    char dir[] = "/tmp/fixture-XXXXXX";
    CHECK(mkdtemp(dir));
    CHECK(chdir(dir) == 0);
    FILE *f = fopen("text", "w+");
    CHECK(f);
    for (int i = 0; i < 1000; i++) fprintf(f, "line %d\n", i);
    CHECK(fseek(f, -9, SEEK_END) == 0);
    char line[32];
    CHECK(fgets(line, sizeof line, f));
    printf("%ld %s", ftell(f), line);
    fclose(f);
    struct stat st;
    CHECK(stat("text", &st) == 0 && S_ISREG(st.st_mode) && st.st_size == 8890);
    CHECK(mkdir("sub", 0755) == 0 && symlink("text", "link") == 0 && link("text", "hard") == 0);
    CHECK(lstat("link", &st) == 0 && S_ISLNK(st.st_mode));
    CHECK(stat("hard", &st) == 0 && st.st_nlink == 2);
    CHECK(mkdir("sub", 0755) == -1 && errno == EEXIST);
    CHECK(open("none", O_RDONLY) == -1 && errno == ENOENT);
    struct dirent **list;
    int n = scandir(".", &list, names, alphasort);
    for (int i = 0; i < n; i++) printf("%s%s", list[i]->d_name, i + 1 < n ? "," : "\n");
    char path[PATH_MAX];
    CHECK(realpath("link", path) && strcmp(strrchr(path, '/'), "/text") == 0);
    CHECK(rename("text", "sub/moved") == 0 && access("text", F_OK) == -1 && unlink("link") == 0);

    int fd = open("sub/moved", O_RDWR);
    char *map = mmap(NULL, 8890, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(map != MAP_FAILED);
    memcpy(map, "LINE", 4);
    CHECK(msync(map, 8890, MS_SYNC) == 0);
    char b[64] = "";
    struct iovec v[2] = {{b, 4}, {b + 10, 3}};
    CHECK(preadv(fd, v, 2, 0) == 7);
    printf("%.4s %.3s\n", b, b + 10);
    CHECK(munmap(map, 8890) == 0 && ftruncate(fd, 5) == 0 && lseek(fd, 0, SEEK_END) == 5);
    CHECK(fcntl(fd, F_GETFD) == 0 && fcntl(fd, F_SETFD, FD_CLOEXEC) == 0 && fcntl(fd, F_GETFD) == FD_CLOEXEC);
    close(fd);

    char *mem = mmap(NULL, 4 * 4096, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(mem != MAP_FAILED && mprotect(mem + 4096, 4096, PROT_READ | PROT_WRITE) == 0);
    mem[4096] = 1;
    CHECK(munmap(mem, 4 * 4096) == 0);
    CHECK(mprotect(mem + 1, 1, PROT_READ) == -1 && errno == EINVAL);

    // A program looks at its own memory like this where it does not know if there is some.
    char *own = mmap(NULL, 2 * 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(own != MAP_FAILED && mprotect(own + 4096, 4096, PROT_NONE) == 0);
    memcpy(own + 4090, "memory", 6);
    struct iovec to = {b, 20}, from = {own + 4090, 20}, parts[2] = {{own + 4092, 4}, {own + 4090, 2}};
    CHECK(process_vm_readv(getpid(), &to, 1, &from, 1, 0) == 6 && memcmp(b, "memory", 6) == 0);
    CHECK(process_vm_readv(getpid(), &to, 1, parts, 2, 0) == 6 && memcmp(b, "moryme", 6) == 0);
    from.iov_base = own + 4096;
    CHECK(process_vm_readv(getpid(), &to, 1, &from, 1, 0) == -1 && errno == EFAULT);
    CHECK(process_vm_writev(getpid(), &to, 1, &from, 1, 0) == -1 && errno == EFAULT);
    from.iov_base = own + 4093;
    CHECK(process_vm_writev(getpid(), &to, 1, &from, 1, 0) == 3 && memcmp(own + 4090, "memmor", 6) == 0);
    CHECK(process_vm_readv(getpid(), &to, 1, &from, 1, 1) == -1 && errno == EINVAL);
    // A browser makes its most important data read-only, and wants that no call can write there.
    int ends[2];
    CHECK(pipe(ends) == 0 && write(ends[1], "xy", 2) == 2 && mprotect(own, 4096, PROT_READ) == 0);
    CHECK(mprotect(own + 4096, 4096, PROT_READ | PROT_WRITE) == 0);
    CHECK(read(ends[0], own + 8, 1) == -1 && errno == EFAULT && read(ends[0], own + 4096, 1) == 1 && own[4096] == 'x');
    CHECK(mprotect(own, 4096, PROT_READ | PROT_WRITE) == 0 && read(ends[0], own + 8, 1) == 1 && own[8] == 'y');
    close(ends[0]);
    close(ends[1]);
    CHECK(munmap(own, 2 * 4096) == 0);

    int p[2];
    CHECK(pipe2(p, O_NONBLOCK) == 0 && read(p[0], b, 1) == -1 && errno == EAGAIN);
    CHECK(write(p[1], "abc", 3) == 3);
    struct pollfd pf = {.fd = p[0], .events = POLLIN};
    CHECK(poll(&pf, 1, 1000) == 1 && pf.revents == POLLIN);
    fd_set set;
    FD_ZERO(&set);
    FD_SET(p[0], &set);
    struct timeval tv = {1, 0};
    CHECK(select(p[0] + 1, &set, NULL, NULL, &tv) == 1 && FD_ISSET(p[0], &set));
    int ep = epoll_create1(0), ev = eventfd(3, 0), tf = timerfd_create(CLOCK_MONOTONIC, 0);
    struct epoll_event e = {.events = EPOLLIN, .data.u64 = 0x123456789abcull};
    CHECK(epoll_ctl(ep, EPOLL_CTL_ADD, ev, &e) == 0);
    struct epoll_event got[4];
    CHECK(epoll_wait(ep, got, 4, -1) == 1 && got[0].data.u64 == 0x123456789abcull);
    uint64_t value;
    CHECK(read(ev, &value, 8) == 8 && value == 3 && epoll_wait(ep, got, 4, 0) == 0);
    struct itimerspec it = {.it_value.tv_nsec = 2000000};
    CHECK(timerfd_settime(tf, 0, &it, NULL) == 0 && read(tf, &value, 8) == 8 && value == 1);

    int s = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, 0), one = 1;
    struct sockaddr_in at = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    socklen_t len = sizeof at;
    CHECK(setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one) == 0);
    CHECK(bind(s, (struct sockaddr *)&at, sizeof at) == 0 && listen(s, 5) == 0);
    CHECK(getsockname(s, (struct sockaddr *)&at, &len) == 0 && at.sin_port != 0);
    pthread_t t;
    pthread_create(&t, NULL, echo, &s);
    int c = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(connect(c, (struct sockaddr *)&at, sizeof at) == 0 && write(c, "ping", 4) == 4 && recv(c, b, 4, MSG_WAITALL) == 4);
    printf("%.4s %s\n", b, inet_ntop(AF_INET, &at.sin_addr, line, sizeof line));
    close(c);
    pthread_join(t, NULL);

    int pair[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    char control[CMSG_SPACE(sizeof(int))] = "";
    struct iovec io = {"x", 1};
    struct msghdr m = {.msg_iov = &io, .msg_iovlen = 1, .msg_control = control, .msg_controllen = sizeof control};
    struct cmsghdr *h = CMSG_FIRSTHDR(&m);
    h->cmsg_level = SOL_SOCKET;
    h->cmsg_type = SCM_RIGHTS;
    h->cmsg_len = CMSG_LEN(sizeof(int));
    memcpy(CMSG_DATA(h), &p[0], sizeof(int));
    CHECK(sendmsg(pair[0], &m, 0) == 1);
    memset(control, 0, sizeof control);
    io.iov_base = b;
    CHECK(recvmsg(pair[1], &m, 0) == 1);
    int passed;
    memcpy(&passed, CMSG_DATA(CMSG_FIRSTHDR(&m)), sizeof(int));
    CHECK(passed != p[0] && read(passed, b, 3) == 3 && memcmp(b, "abc", 3) == 0);

    struct ifaddrs *all;
    CHECK(getifaddrs(&all) == 0);
    int found = 0;
    for (struct ifaddrs *i = all; i; i = i->ifa_next)
        if (i->ifa_addr && i->ifa_addr->sa_family == AF_INET && !strcmp(i->ifa_name, "lo") && (i->ifa_flags & IFF_LOOPBACK)) {
            struct sockaddr_in *a = (struct sockaddr_in *)i->ifa_addr, *m = (struct sockaddr_in *)i->ifa_netmask;
            found += a->sin_addr.s_addr == htonl(INADDR_LOOPBACK) && m->sin_addr.s_addr == htonl(0xff000000);
        }
    freeifaddrs(all);
    CHECK(found == 1 && if_nametoindex("lo") == 1 && if_indextoname(1, b) && !strcmp(b, "lo"));

    struct utsname u;
    CHECK(uname(&u) == 0 && strcmp(u.sysname, "Linux") == 0 && strcmp(u.machine, MACHINE) == 0);
    CHECK(prctl(PR_SET_NAME, "fixture") == 0 && prctl(PR_GET_NAME, b) == 0 && strcmp(b, "fixture") == 0);
    struct timespec a, z;
    clockid_t clocks[] = {CLOCK_REALTIME, CLOCK_MONOTONIC, CLOCK_BOOTTIME};
    for (int i = 0; i < 3000; i++) {
        // The library can read a clock without the kernel, and both must agree.
        struct timespec t[3];
        clockid_t c = clocks[i % 3];
        CHECK(clock_gettime(c, &t[0]) == 0 && syscall(SYS_clock_gettime, c, &t[1]) == 0 && clock_gettime(c, &t[2]) == 0);
        for (int k = 0; k < 2; k++)
            CHECK(t[k].tv_sec < t[k + 1].tv_sec || (t[k].tv_sec == t[k + 1].tv_sec && t[k].tv_nsec <= t[k + 1].tv_nsec));
    }
    clock_gettime(CLOCK_MONOTONIC, &a);
    usleep(3000);
    clock_gettime(CLOCK_MONOTONIC, &z);
    long us = (z.tv_sec - a.tv_sec) * 1000000 + (z.tv_nsec - a.tv_nsec) / 1000;
    CHECK(us >= 3000 && us < 2000000);
    CHECK(read(-1, b, 1) == -1 && errno == EBADF);
    CHECK(write(p[1], (void *)8, 1) == -1 && errno == EFAULT);
    CHECK(syscall(SYS_gettid) == getpid() && sysconf(_SC_PAGESIZE) == 4096 && sysconf(_SC_NPROCESSORS_ONLN) > 0);
    // A call changes no way to round, and one in the code of the program itself keeps all registers.
    CHECK(fesetround(FE_UPWARD) == 0 && getppid() >= 0 && fegetround() == FE_UPWARD && fesetround(FE_TONEAREST) == 0);
#if defined(__x86_64__)
    unsigned short plain = 0x37f, single = 0x7f, now;
    asm volatile("fldcw %0" :: "m"(single));
    pid_t parent = getppid();
    asm volatile("fnstcw %0; fldcw %1" : "=m"(now) : "m"(plain));
    CHECK(parent >= 0 && now == single);
    long pid, kept;
    asm volatile("movq %2, %%xmm15; syscall; movq %%xmm15, %1" : "=a"(pid), "=r"(kept) : "r"(0x123456789L), "a"(SYS_getpid) : "rcx", "r11", "xmm15", "memory");
    CHECK(pid == getpid() && kept == 0x123456789L);
#endif
    puts("all calls work");
    return 0;
}
