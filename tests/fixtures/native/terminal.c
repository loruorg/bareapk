// A terminal without a device, as an app that shows one uses it: the side of the screen, a session with a shell in it, its
// commands in groups, and the keys that are signals.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pty.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>

static volatile sig_atomic_t heard;

static void hear(int signal) {
    heard = signal;
}

// Shows the characters that move a cursor by name.
static void show(const char *before, const char *text) {
    printf("%s: ", before);
    for (; *text; text++) {
        if (*text == '\r') printf("<return>");
        else if (*text == '\n') printf("<line>");
        else if (*text == '\b') printf("<back>");
        else putchar(*text);
    }
    putchar('\n');
}

// Reads from the screen until a text has come.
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
            show("screen", text);
            return;
        }
        struct pollfd ready = {master, POLLIN, 0};
        if (poll(&ready, 1, 10000) != 1) break;
        ssize_t count = read(master, all + length, sizeof all - 1 - length);
        if (count <= 0) break;
        length += (size_t)count;
    }
    show("not on the screen", text);
    show("but", all);
}

static void say(const char *text) {
    if (write(1, text, strlen(text)) < 0) _exit(98);
}

// The program in the terminal: a small shell with two commands.
static void shell(void) {
    char text[256];
    signal(SIGTTOU, SIG_IGN);
    // Without `SA_RESTART`, so that the read ends.
    struct sigaction action = {.sa_handler = hear};
    sigaction(SIGWINCH, &action, NULL);
    snprintf(text, sizeof text, "shell tty %d leads %d front %d own %d\n", isatty(0), getsid(0) == getpid(), tcgetpgrp(0) == getpgrp(),
            open("/dev/tty", O_RDWR | O_CLOEXEC) >= 0);
    say(text);
    for (;;) {
        ssize_t count = read(0, text, sizeof text - 1);
        if (count < 0 && errno == EINTR) {
            struct winsize size;
            ioctl(0, TIOCGWINSZ, &size);
            snprintf(text, sizeof text, "signal %d, %d x %d\n", heard, size.ws_col, size.ws_row);
            say(text);
            continue;
        }
        if (count <= 0) {
            say("over\n");
            _exit(7);
        }
        text[count] = 0;
        if (strcmp(text, "wait\n") == 0) {
            pid_t command = fork();
            if (command == 0) {
                setpgid(0, 0);
                tcsetpgrp(0, getpid());
                say("waiting\n");
                for (;;) pause();
            }
            setpgid(command, command);
            int status = 0;
            while (waitpid(command, &status, 0) < 0 && errno == EINTR) {}
            tcsetpgrp(0, getpgrp());
            snprintf(text, sizeof text, "command ended by signal %d\n", WIFSIGNALED(status) ? WTERMSIG(status) : -1);
            say(text);
        } else {
            char answer[300];
            snprintf(answer, sizeof answer, "line of %zd\n", count);
            say(answer);
        }
    }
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
    struct winsize size = {.ws_row = 24, .ws_col = 80};
    int master;
    char name[64];
    pid_t child = forkpty(&master, name, NULL, &size);
    if (child < 0) return printf("no terminal: %s\n", strerror(errno)), 1;
    if (child == 0) shell();
    printf("name %s\n", strncmp(name, "/dev/pts/", 9) == 0 ? "ok" : name);
    expect(master, "shell tty 1 leads 1 front 1 own 1\r\n");
    write(master, "abx\177c\r", 6);
    expect(master, "abx\b \bc\r\nline of 4\r\n");
    size.ws_col = 100;
    ioctl(master, TIOCSWINSZ, &size);
    expect(master, "signal 28, 100 x 24\r\n");
    write(master, "wait\r", 5);
    expect(master, "waiting\r\n");
    write(master, "\003", 1);
    expect(master, "^Ccommand ended by signal 2\r\n");
    // Without lines and echo, a program gets each key.
    struct termios keys;
    printf("settings %d\n", tcgetattr(master, &keys));
    printf("lines %d, speed %d\n", (keys.c_lflag & ICANON) != 0, cfgetospeed(&keys) == B38400);
    cfmakeraw(&keys);
    printf("raw %d\n", tcsetattr(master, TCSANOW, &keys));
    write(master, "\003", 1);
    expect(master, "line of 1\n");
    write(master, "\004\004", 2);
    expect(master, "line of 2\n");
    keys.c_lflag |= ICANON;
    tcsetattr(master, TCSANOW, &keys);
    write(master, "x\n\004", 3);
    expect(master, "line of 2\nover\n");
    int status = 0;
    waitpid(child, &status, 0);
    printf("shell ended with %d\n", WIFEXITED(status) ? WEXITSTATUS(status) : -1);
    char last;
    ssize_t got = read(master, &last, 1);
    printf("nobody writes: %zd %s\n", got, strerror(errno));
    close(master);

    // The screen goes first.
    child = forkpty(&master, NULL, NULL, NULL);
    if (child == 0) {
        say("ready\n");
        for (;;) pause();
    }
    expect(master, "ready\r\n");
    close(master);
    waitpid(child, &status, 0);
    printf("without a screen: signal %d\n", WIFSIGNALED(status) ? WTERMSIG(status) : -1);
    printf("no terminal here: %s\n", open("/dev/tty", O_RDWR) < 0 ? strerror(errno) : "there is one");
    return 0;
}
