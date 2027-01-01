// Programs that stand still and go on: with the keys of a terminal, with signals from another process, in the middle of a
// calculation and of a wait, and what the parent hears of it.
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <pty.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

static volatile sig_atomic_t children, continued, finished;

static void on_child(int s) {
    (void)s;
    children++;
}

static void on_continue(int s) {
    (void)s;
    continued++;
}

static void on_finish(int s) {
    (void)s;
    finished++;
}

static const char *how(int status) {
    static char text[64];
    if (WIFEXITED(status)) snprintf(text, sizeof text, "ends with %d", WEXITSTATUS(status));
    else if (WIFSTOPPED(status)) snprintf(text, sizeof text, "stops with signal %d", WSTOPSIG(status));
    else if (WIFCONTINUED(status)) snprintf(text, sizeof text, "goes on");
    else snprintf(text, sizeof text, "ends with signal %d", WTERMSIG(status));
    return text;
}

static const char *next(pid_t child, int options) {
    int status = 0;
    pid_t got;
    do got = waitpid(child, &status, options);
    while (got < 0 && errno == EINTR);
    return got == child ? how(status) : got == 0 ? "nothing new" : "nobody";
}

static void pause_ms(long ms) {
    struct timespec left = {ms / 1000, ms % 1000 * 1000000};
    while (nanosleep(&left, &left) && errno == EINTR) {}
}

static long now_ms(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

static char state_of(pid_t pid) {
    char path[64], text[256] = "";
    snprintf(path, sizeof path, "/proc/%d/stat", pid);
    FILE *file = fopen(path, "r");
    if (!file) return '-';
    if (!fgets(text, sizeof text, file)) text[0] = 0;
    fclose(file);
    char *end = strrchr(text, ')');
    // A program that runs has one of several letters.
    return end && end[2] == 'T' ? 'T' : 'R';
}

// Nothing counts on while the process stands still.
static void calculation(void) {
    volatile unsigned *counter = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    struct sigaction action = {.sa_handler = on_child};
    sigaction(SIGCHLD, &action, NULL);
    pid_t child = fork();
    if (child == 0) {
        signal(SIGCONT, on_continue);
        signal(SIGUSR1, on_finish);
        while (!finished) ++*counter;
        _exit(continued == 1 ? 3 : 2);
    }
    while (*counter == 0) pause_ms(1);
    printf("%s\n", next(child, WNOHANG | WUNTRACED));
    kill(child, SIGSTOP);
    const char *news = next(child, WUNTRACED);
    printf("a calculation %s, state %c, signals %d\n", news, state_of(child), children);
    unsigned before = *counter;
    pause_ms(30);
    printf("it %s\n", *counter == before ? "stands still" : "counts on");
    printf("%s\n", next(child, WNOHANG | WUNTRACED));
    kill(child, SIGCONT);
    news = next(child, WCONTINUED);
    // The signal can come a moment after the news.
    for (int i = 0; i < 1000 && children < 2; i++) pause_ms(1);
    printf("it %s, state %c, signals %d\n", news, state_of(child), children);
    kill(child, SIGUSR1);
    printf("it %s\n", next(child, 0));
    action.sa_flags = SA_NOCLDSTOP;
    sigaction(SIGCHLD, &action, NULL);
}

// The end comes also to one that stands still, and other signals wait.
static void ends(void) {
    siginfo_t info;
    children = 0;
    for (int kind = 0; kind < 2; kind++) {
        pid_t child = fork();
        if (child == 0) for (;;) pause();
        kill(child, SIGSTOP);
        memset(&info, 0, sizeof info);
        waitid(P_PID, (id_t)child, &info, WSTOPPED);
        printf("waitid: own %d, code %d, value %d\n", info.si_pid == child, info.si_code == CLD_STOPPED, info.si_status);
        kill(child, kind ? SIGKILL : SIGTERM);
        if (kind == 0) {
            pause_ms(30);
            printf("%s\n", next(child, WNOHANG));
            kill(child, SIGCONT);
        }
        printf("it %s\n", next(child, 0));
    }
    printf("signals without those for a stop: %d\n", children);
}

// A wait begins again after a stop, and a sleep is no longer than it was meant to be.
static void waits(void) {
    int ends[2];
    if (pipe(ends)) return;
    pid_t child = fork();
    if (child == 0) {
        char byte = 0;
        ssize_t got = read(ends[0], &byte, 1);
        struct pollfd ready = {ends[0], POLLIN, 0};
        int found = poll(&ready, 1, 10000);
        _exit(got == 1 && byte == 'a' && found == 1 ? 4 : errno);
    }
    for (const char *byte = "ab"; *byte; byte++) {
        pause_ms(20);
        kill(child, SIGSTOP);
        printf("a wait %s\n", next(child, WUNTRACED));
        kill(child, SIGCONT);
        pause_ms(20);
        if (write(ends[1], byte, 1) != 1) return;
    }
    printf("it %s\n", next(child, 0));
    child = fork();
    if (child == 0) {
        long start = now_ms();
        struct timespec time = {0, 400 * 1000000};
        int result = nanosleep(&time, NULL);
        long took = now_ms() - start;
        _exit(result == 0 && took >= 400 && took < 750 ? 5 : 6);
    }
    pause_ms(250);
    kill(child, SIGSTOP);
    printf("a sleep %s\n", next(child, WUNTRACED));
    kill(child, SIGCONT);
    printf("it %s\n", next(child, 0));
}

static void expect(int master, const char *text) {
    static char all[4096];
    static size_t length;
    for (;;) {
        all[length] = 0;
        char *found = strstr(all, text);
        if (found) {
            size_t used = (size_t)(found - all) + strlen(text);
            memmove(all, all + used, length - used);
            length -= used;
            printf("screen: %.*s\n", (int)strcspn(text, "\r\n"), text);
            return;
        }
        struct pollfd ready = {master, POLLIN, 0};
        if (poll(&ready, 1, 10000) != 1) break;
        ssize_t count = read(master, all + length, sizeof all - 1 - length);
        if (count <= 0) break;
        length += (size_t)count;
    }
    printf("not on the screen: %s, but %s\n", text, all);
}

static void command(void) {
    char line[64];
    setpgid(0, 0);
    signal(SIGTTOU, SIG_IGN);
    tcsetpgrp(0, getpid());
    signal(SIGTTOU, SIG_DFL);
    printf("type\n");
    ssize_t count = read(0, line, sizeof line - 1);
    line[count > 0 ? count - 1 : 0] = 0;
    printf("got %s\n", line);
    _exit(9);
}

// Without the keys, a command stops when it wants one, and when it changes the terminal. One that does not hear the signals
// reads nothing, but may change the terminal.
static void behind(void) {
    for (int kind = 0; kind < 4; kind++) {
        pid_t child = fork();
        if (child == 0) {
            char byte;
            struct termios now;
            setpgid(0, 0);
            signal(SIGTTIN, kind & 1 ? SIG_IGN : SIG_DFL);
            signal(SIGTTOU, kind & 1 ? SIG_IGN : SIG_DFL);
            if (kind < 2) _exit(read(0, &byte, 1) < 0 && errno == EIO ? 10 : 11);
            _exit(tcgetattr(0, &now) == 0 && tcsetattr(0, TCSANOW, &now) == 0 ? 12 : 13);
        }
        setpgid(child, child);
        const char *news = next(child, WUNTRACED);
        printf("behind, %s\n", news);
        if (strstr(news, "stops")) {
            kill(-child, SIGKILL);
            next(child, 0);
        }
    }
}

// A small shell: it starts a command, hears that it has stopped, and brings it back.
static void shell(void) {
    setvbuf(stdout, NULL, _IONBF, 0);
    signal(SIGTTOU, SIG_IGN);
    // Nobody in this session could let the shell go on.
    signal(SIGTSTP, SIG_DFL);
    raise(SIGTSTP);
    printf("shell\n");
    pid_t child = fork();
    if (child == 0) command();
    setpgid(child, child);
    printf("command %s\n", next(child, WUNTRACED));
    tcsetpgrp(0, getpgrp());
    tcsetpgrp(0, child);
    kill(-child, SIGCONT);
    printf("command %s\n", next(child, WCONTINUED));
    printf("command %s\n", next(child, WUNTRACED));
    tcsetpgrp(0, getpgrp());
    behind();
    _exit(0);
}

static void keys(void) {
    int master;
    pid_t child = forkpty(&master, NULL, NULL, NULL);
    if (child == 0) shell();
    expect(master, "shell\r\n");
    expect(master, "type\r\n");
    // The half line stays for the command.
    write(master, "on\032", 3);
    expect(master, "command stops with signal 20\r\n");
    expect(master, "command goes on\r\n");
    write(master, "off\r", 4);
    expect(master, "got off\r\n");
    expect(master, "command ends with 9\r\n");
    expect(master, "behind, stops with signal 21\r\n");
    expect(master, "behind, ends with 10\r\n");
    expect(master, "behind, stops with signal 22\r\n");
    expect(master, "behind, ends with 12\r\n");
    printf("shell %s\n", next(child, 0));
    close(master);
}

// Does it again as a program of its own. The first program is the app, whose children must start another program at once.
static int again(char *self) {
    char *arguments[] = {self, "program", NULL};
    pid_t child = fork();
    if (child == 0) {
        execv("/proc/self/exe", arguments);
        _exit(97);
    }
    int status = 0;
    waitpid(child, &status, 0);
    return WIFEXITED(status) ? WEXITSTATUS(status) : 96;
}

int main(int count, char **arguments) {
    if (count == 1) return again(arguments[0]);
    setvbuf(stdout, NULL, _IONBF, 0);
    calculation();
    ends();
    waits();
    keys();
    return 0;
}
