// Processes: fork, vfork and execve, waiting for them, signals between them, and what a new program keeps.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;
static char self[PATH_MAX];
static volatile sig_atomic_t ended;

static void say(const char *format, ...) {
    char text[512];
    va_list all;
    va_start(all, format);
    int length = vsnprintf(text, sizeof text, format, all);
    va_end(all);
    if (write(1, text, length) != length) _exit(99);
}

static const char *how(int status) {
    static char text[64];
    if (WIFEXITED(status)) snprintf(text, sizeof text, "exit %d", WEXITSTATUS(status));
    else snprintf(text, sizeof text, "signal %d", WTERMSIG(status));
    return text;
}

static const char *wait_for(pid_t pid) {
    int status = 0;
    pid_t got;
    do got = waitpid(pid, &status, 0);
    while (got < 0 && errno == EINTR);
    return got > 0 && got == pid ? how(status) : "nobody";
}

static void *late(void *unused) {
    usleep(20000);
    say("  a thread goes on without the main thread\n");
    return unused;
}

static void on_child(int s) {
    (void)s;
    ended++;
}

// A copy of a process changes what is its own: variables, the heap, other memory, and memory that it gives back.
static int own_memory(void) {
    static int number = 1;
    const size_t size = 1 << 20, half = size / 2;
    char *text = strdup("heap");
    char *page = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memset(page, 'a', half);
    // Allocators reserve addresses, and put new memory in the place of blocks that are free.
    const int fixed = MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED;
    char *later = mmap(NULL, size, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    int out[2];
    if (pipe(out)) return 1;
    pid_t pid = fork();
    if (!pid) {
        // More than a pipe holds.
        for (int i = 0; i < 200; i++)
            if (write(out[1], page, 1000) != 1000) _exit(9);
        number = 2;
        strcpy(text, "copy");
        free(text);
        memset(page, 'c', size);
        mprotect(page, half, PROT_READ);
        if (mmap(page + half, half, PROT_NONE, fixed, -1, 0) != page + half) _exit(10);
        if (mmap(later, half, PROT_READ | PROT_WRITE, fixed, -1, 0) != later) _exit(11);
        memset(later, 'l', half);
        munmap(page, size);
        for (int i = 0; i < 2000; i++)
            if (!strdup("a text for the heap of the copy")) _exit(8);
        pid = fork();
        if (!pid) {
            number = 3;
            _exit(number + 1);
        }
        _exit(!strcmp(wait_for(pid), "exit 4") && number == 2 ? 6 : 7);
    }
    close(out[1]);
    char part[1000];
    ssize_t length;
    size_t sum = 0;
    while ((length = read(out[0], part, sizeof part)) > 0) sum += length;
    say("  a copy: %s, %zu bytes came\n", wait_for(pid), sum);
    int is_same = page[0] == 'a' && page[half - 1] == 'a' && !page[half] && !page[size - 1];
    page[0] = page[half] = 'b';
    is_same &= !mprotect(later, size, PROT_READ | PROT_WRITE) && !later[0] && !later[half];
    say("  here is %d %s %d\n", number, text, is_same);
    free(text);
    for (int i = 0; i < 2000; i++) free(strdup("a text for the heap"));
    return munmap(page, size);
}

// The program as a child.
static int child(int argc, char **argv) {
    const char *mode = argv[1];
    if (!strcmp(mode, "show")) {
        const char *rose = getenv("ROSE");
        say("  %s has %d arguments, the last is '%s', ROSE is %s\n", argv[0], argc, argv[argc - 1], rose ? rose : "not there");
        return 3;
    }
    if (!strcmp(mode, "family")) {
        say("  parent %d, number %d\n", getppid() == atoi(argv[2]), getpid() != atoi(argv[2]));
        return 0;
    }
    if (!strcmp(mode, "files")) {
        say("  kept %d, closed %d\n", fcntl(atoi(argv[2]), F_GETFD) >= 0, fcntl(atoi(argv[3]), F_GETFD) < 0);
        return 0;
    }
    if (!strcmp(mode, "sleep")) {
        say("  sleeps\n");
        for (;;) pause();
    }
    if (!strcmp(mode, "again")) {
        char number[16];
        snprintf(number, sizeof number, "%d", getpid());
        execl(self, "renamed", "same", number, NULL);
        return 98;
    }
    if (!strcmp(mode, "same")) {
        say("  %s is the same process: %d\n", argv[0], getpid() == atoi(argv[2]));
        return 6;
    }
    if (!strcmp(mode, "threads")) {
        pthread_t thread;
        pthread_create(&thread, NULL, late, NULL);
        pthread_exit(NULL);
    }
    if (!strcmp(mode, "masks")) {
        sigset_t blocked;
        sigprocmask(SIG_BLOCK, NULL, &blocked);
        struct sigaction pipe_, user;
        sigaction(SIGPIPE, NULL, &pipe_);
        sigaction(SIGUSR1, NULL, &user);
        say("  ignored %d, handled %d, blocked %d\n", pipe_.sa_handler == SIG_IGN, user.sa_handler != SIG_DFL,
            sigismember(&blocked, SIGUSR2));
        return 0;
    }
    if (!strcmp(mode, "crash")) abort();
    if (!strcmp(mode, "copies")) return own_memory();
    if (!strcmp(mode, "write")) {
        // To nobody.
        int out[2];
        if (argc > 2) signal(SIGPIPE, SIG_IGN);
        if (pipe(out) || close(out[0])) return 1;
        return write(out[1], "x", 1) < 0 ? errno : 0;
    }
    if (!strcmp(mode, "folder")) {
        char folder[PATH_MAX];
        say("  works in %s\n", getcwd(folder, sizeof folder));
        return 0;
    }
    if (!strcmp(mode, "read")) {
        char text[64];
        ssize_t length = read(0, text, sizeof text);
        say("  reads %.*s\n", (int)length, text);
        return 0;
    }
    return 97;
}

static pid_t start(char **arguments, char **variables) {
    pid_t pid = fork();
    if (pid) return pid;
    execve(self, arguments, variables);
    _exit(127);
}

#define START(...) start((char *[]){__VA_ARGS__, NULL}, environ)

static void programs(void) {
    char *variables[] = {"ROSE=red", NULL};
    say("show: %s\n", wait_for(start((char *[]){"flower", "show", "b c", "", NULL}, variables)));
    char number[16];
    snprintf(number, sizeof number, "%d", getpid());
    say("family: %s\n", wait_for(START("p", "family", number)));
    say("again: %s\n", wait_for(START("p", "again")));
    say("threads: %s\n", wait_for(START("p", "threads")));
    say("crash: %s\n", wait_for(START("p", "crash")));
    say("copies: %s\n", wait_for(START("p", "copies")));
    say("nobody reads: %s\n", wait_for(START("p", "write")));
    say("it is ignored: %s\n", wait_for(START("p", "write", "on")));
}

static void copies(void) {
    volatile int number = 1;
    pid_t pid = fork();
    if (!pid) {
        number = 5;
        _exit(number);
    }
    say("fork: %s, the parent has %d\n", wait_for(pid), number);
    pid = vfork();
    if (!pid) {
        execl("/nowhere/program", "program", NULL);
        _exit(errno == ENOENT ? 21 : 22);
    }
    say("vfork: %s\n", wait_for(pid));
    errno = 0;
    pid = START("p", "folder");
    say("folder: %s, errno %d\n", wait_for(pid), errno);
    pid = fork();
    if (!pid) {
        if (chdir("/proc") || setsid() != getpid()) _exit(23);
        execl(self, "p", "folder", NULL);
        _exit(24);
    }
    char here[PATH_MAX];
    say("moved: %s, the parent is still in %s\n", wait_for(pid), getcwd(here, sizeof here));
    execl("/proc/version", "version", NULL);
    say("no program: %d, a folder: %d\n", errno == EACCES, execl("/proc", "proc", NULL) < 0 && errno == EACCES);
}

static void files(void) {
    int kept = dup(1), closed = fcntl(1, F_DUPFD_CLOEXEC, 0);
    char a[16], b[16];
    snprintf(a, sizeof a, "%d", kept);
    snprintf(b, sizeof b, "%d", closed);
    say("files: %s\n", wait_for(START("p", "files", a, b)));
    close(kept);
    close(closed);
    int in[2], out[2];
    if (pipe2(in, O_CLOEXEC) || pipe2(out, O_CLOEXEC)) return;
    pid_t pid = fork();
    if (!pid) {
        dup2(in[0], 0);
        dup2(out[1], 1);
        execl(self, "p", "read", NULL);
        _exit(1);
    }
    close(in[0]);
    close(out[1]);
    if (write(in[1], "tulips", 6) != 6) return;
    char text[64];
    ssize_t length = read(out[0], text, sizeof text);
    say("piped:%.*s", (int)length, text);
    say("the end: %zd, %s\n", read(out[0], text, sizeof text), wait_for(pid));
    close(in[1]);
    close(out[0]);
    // A grandchild outlives its parent.
    if (pipe2(out, O_CLOEXEC)) return;
    pid = fork();
    if (!pid) {
        if (!fork()) {
            dup2(out[1], 1);
            execl(self, "p", "show", "late", NULL);
            _exit(1);
        }
        _exit(0);
    }
    close(out[1]);
    say("twice: %s\n", wait_for(pid));
    length = read(out[0], text, sizeof text);
    say("grandchild:%d %s\n", length > 0 && read(out[0], text, sizeof text) == 0, wait_for(-1));
    close(out[0]);
}

static void waits(void) {
    int out[2];
    if (pipe2(out, O_CLOEXEC)) return;
    pid_t pid = fork();
    if (!pid) {
        dup2(out[1], 1);
        execl(self, "p", "sleep", NULL);
        _exit(1);
    }
    close(out[1]);
    char text[64];
    ssize_t length = read(out[0], text, sizeof text);
    int status = 0;
    say("runs:%.*s", (int)length, text);
    say("ready: %d, there: %d\n", waitpid(pid, &status, WNOHANG), kill(pid, 0));
    kill(pid, SIGTERM);
    siginfo_t info;
    memset(&info, 0, sizeof info);
    waitid(P_PID, pid, &info, WEXITED | WNOWAIT);
    say("details: %d %d %d %d\n", info.si_signo == SIGCHLD, info.si_code == CLD_KILLED, info.si_pid == pid, info.si_status);
    struct rusage usage;
    pid_t got = wait4(pid, &status, 0, &usage);
    say("then: %d, %s\n", got == pid, how(status));
    say("gone: %d %d\n", kill(pid, 0) < 0 && errno == ESRCH, waitpid(-1, &status, 0) < 0 && errno == ECHILD);
    close(out[0]);

    struct sigaction action = {.sa_handler = on_child, .sa_flags = SA_RESTART};
    sigaction(SIGCHLD, &action, NULL);
    signal(SIGPIPE, SIG_IGN);
    signal(SIGUSR1, on_child);
    sigset_t two, before;
    sigemptyset(&two);
    sigaddset(&two, SIGUSR2);
    sigprocmask(SIG_BLOCK, &two, &before);
    say("masks: %s\n", wait_for(START("p", "masks")));
    sigprocmask(SIG_SETMASK, &before, NULL);
    for (int i = 0; i < 100 && !ended; i++) usleep(10000);
    say("heard: %d\n", ended);
}

int main(int argc, char **argv) {
    ssize_t length = readlink("/proc/self/exe", self, sizeof self - 1);
    if (length < 0) return 96;
    if (argc > 1) return child(argc, argv);
    if (chdir("/")) return 95;
    programs();
    copies();
    files();
    waits();
    return 0;
}
