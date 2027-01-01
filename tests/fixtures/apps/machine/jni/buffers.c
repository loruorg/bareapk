// Buffers that go through a socket to another process. Both ends are here.
#include <android/hardware_buffer.h>
#include <android/log.h>
#include <android/sharedmem.h>
#include <dlfcn.h>
#include <linux/ashmem.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <unistd.h>

#define LOG(...) __android_log_print(ANDROID_LOG_INFO, "Machine", __VA_ARGS__)
#define BOTH (AHARDWAREBUFFER_USAGE_CPU_READ_OFTEN | AHARDWAREBUFFER_USAGE_CPU_WRITE_OFTEN)

static uint32_t* pixels_of(AHardwareBuffer* buffer) {
    void* pixels = NULL;
    AHardwareBuffer_lock(buffer, BOTH, -1, NULL, &pixels);
    return pixels;
}

// This function came with Android 12.
static uint64_t number_of(AHardwareBuffer* buffer) {
    int (*get)(const AHardwareBuffer*, uint64_t*) = dlsym(RTLD_DEFAULT, "AHardwareBuffer_getId");
    uint64_t number = 0;
    if (get != NULL) get(buffer, &number);
    return number;
}

// Memory that others may only read. They ask the kernel for it.
static void share_memory(void) {
    int fd = ASharedMemory_create("rose", 4096);
    int* own = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    int before = ioctl(fd, ASHMEM_GET_PROT_MASK), done = ASharedMemory_setProt(fd, PROT_READ);
    own[7] = 42;
    int* theirs = mmap(NULL, 4096, PROT_READ, MAP_SHARED, fd, 0);
    LOG("memory of %zu, rights %d then %d, %d, reads %d, write refused %d", ASharedMemory_getSize(fd), before,
        ioctl(fd, ASHMEM_GET_PROT_MASK), done, theirs[7],
        mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0) == MAP_FAILED);
    munmap(own, 4096);
    munmap(theirs, 4096);
    close(fd);
}

void share_buffers(void) {
    int ends[2];
    socketpair(AF_UNIX, SOCK_STREAM, 0, ends);
    AHardwareBuffer_Desc wish = {.width = 8, .height = 4, .layers = 1, .format = AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM,
                                 .usage = BOTH | AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE};
    AHardwareBuffer *own = NULL, *theirs = NULL;
    AHardwareBuffer_allocate(&wish, &own);
    pixels_of(own)[3] = 0xff336699;
    AHardwareBuffer_unlock(own, NULL);
    // Bytes of the app stay beside the message.
    int sent = AHardwareBuffer_sendHandleToUnixSocket(own, ends[0]);
    write(ends[0], "!", 1);
    int received = AHardwareBuffer_recvHandleFromUnixSocket(ends[1], &theirs);
    char mark = 0;
    read(ends[1], &mark, 1);
    AHardwareBuffer_Desc got = {0};
    AHardwareBuffer_describe(theirs, &got);
    LOG("buffer sent %d, received %d, %ux%u format %u, then %c", sent, received, got.width, got.height, got.format, mark);
    uint32_t* pixels = pixels_of(theirs);
    LOG("pixel %08x, same number %d", pixels[3], number_of(own) == number_of(theirs));
    pixels[4] = 0xff010203;
    AHardwareBuffer_unlock(theirs, NULL);
    AHardwareBuffer_release(theirs);
    LOG("written there %08x", pixels_of(own)[4]);
    AHardwareBuffer_unlock(own, NULL);
    AHardwareBuffer_release(own);
    share_memory();
    close(ends[0]);
    LOG("nobody sends %d", AHardwareBuffer_recvHandleFromUnixSocket(ends[1], &theirs) != 0);
    close(ends[1]);
}
