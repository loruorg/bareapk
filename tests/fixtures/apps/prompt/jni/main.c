// A shell in a terminal, as apps with a terminal start it.

#include <fcntl.h>
#include <jni.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <sys/wait.h>
#include <unistd.h>

#include "android_native_app_glue.h"

// Each library of a test app has the code for `NativeActivity`.
void android_main(struct android_app* app) {}

// Starts the shell of the system as the first process of a session that has the terminal.
JNIEXPORT jint JNICALL Java_com_bareapk_prompt_Prompt_start(JNIEnv* env, jclass class, jint master, jstring folder) {
    char name[64];
    if (grantpt(master) || unlockpt(master) || ptsname_r(master, name, sizeof name)) return -1;
    const char* home = (*env)->GetStringUTFChars(env, folder, NULL);
    pid_t pid = fork();
    if (pid == 0) {
        setsid();
        int terminal = open(name, O_RDWR);
        if (terminal < 0) _exit(1);
        for (int i = 0; i < 3; i++) dup2(terminal, i);
        if (terminal > 2) close(terminal);
        if (chdir(home)) _exit(2);
        char* arguments[] = {"/system/bin/sh", "-", NULL};
        char* variables[] = {"TERM=xterm", "PATH=/system/bin", "ENV=start.sh", NULL};
        execve(arguments[0], arguments, variables);
        _exit(3);
    }
    (*env)->ReleaseStringUTFChars(env, folder, home);
    return pid;
}

JNIEXPORT jstring JNICALL Java_com_bareapk_prompt_Prompt_name(JNIEnv* env, jclass class, jint master) {
    char name[64];
    return ptsname_r(master, name, sizeof name) ? NULL : (*env)->NewStringUTF(env, name);
}

JNIEXPORT jint JNICALL Java_com_bareapk_prompt_Prompt_size(JNIEnv* env, jclass class, jint master, jint columns, jint rows) {
    struct winsize size = {.ws_row = (unsigned short)rows, .ws_col = (unsigned short)columns};
    return ioctl(master, TIOCSWINSZ, &size);
}

JNIEXPORT jint JNICALL Java_com_bareapk_prompt_Prompt_end(JNIEnv* env, jclass class, jint pid) {
    int status = 0;
    waitpid(pid, &status, 0);
    return WIFEXITED(status) ? WEXITSTATUS(status) : -WTERMSIG(status);
}
