/* A library that is a program too. The app starts it in a process of its own, where there is no Java. */

#include <android/choreographer.h>
#include <android/looper.h>
#include <android/sharedmemory.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>

#ifdef __LP64__
#define LINKER "/system/bin/linker64"
#else
#define LINKER "/system/bin/linker"
#endif

/* With this section the kernel runs the file through the linker. */
__attribute__((used, section(".interp"))) static const char linker[] = LINKER;

/* The glue for native activities wants it. */
struct android_app;
void android_main(struct android_app* app) {}

static int on_pipe(int fd, int events, void* data) {
    char c = 0;
    read(fd, &c, 1);
    printf("pipe %c events %d %s\n", c, events, (const char*)data);
    return 0;
}

static void on_frame(int64_t nanos, void* data) {
    *(int*)data = nanos > 0;
}

/* The stack of a new process has another alignment than that of a function that somebody calls. */
#ifdef __x86_64__
__attribute__((force_align_arg_pointer))
#endif
__attribute__((noreturn)) void _start(void) {
    int memory = ASharedMemory_create("shared", 4096);
    char* bytes = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, memory, 0);
    if (bytes == MAP_FAILED) exit(1);
    bytes[4095] = 'x';
    printf("memory %zu %c\n", ASharedMemory_getSize(memory), bytes[4095]);

    int is_new = ALooper_forThread() == NULL;
    ALooper* looper = ALooper_prepare(ALOOPER_PREPARE_ALLOW_NON_CALLBACKS);
    printf("new looper %d\n", is_new && looper != NULL && looper == ALooper_forThread());
    int ends[2];
    pipe(ends);
    write(ends[1], "x", 1);
    ALooper_addFd(looper, ends[0], ALOOPER_POLL_CALLBACK, ALOOPER_EVENT_INPUT, on_pipe, "data");
    printf("poll %d\n", ALooper_pollOnce(5000, NULL, NULL, NULL));

    int came = 0;
    AChoreographer_postFrameCallback64(AChoreographer_getInstance(), on_frame, &came);
    for (int i = 0; i < 10 && !came; i++) ALooper_pollOnce(1000, NULL, NULL, NULL);
    printf("frame %d\n", came);
    exit(0);
}
