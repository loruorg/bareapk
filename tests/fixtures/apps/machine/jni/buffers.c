// Buffers that go through a socket to another process. Both ends are here.
#include <android/hardware_buffer.h>
#include <android/log.h>
#include <dlfcn.h>
#include <string.h>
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
    // Programs with a graphics driver of their own read the head of a buffer: a base, and then the numbers.
    const struct { int magic, version; void* base[6]; int width, height, stride, format; }* head =
        (const void*)((void**)theirs + 2);
    LOG("head %x, %d, %dx%d, row %d, format %d, can be held %d", head->magic, head->version >= 96, head->width, head->height,
        head->stride >= 8, head->format, head->base[4] != NULL && head->base[5] != NULL);
    uint32_t* pixels = pixels_of(theirs);
    LOG("pixel %08x, same number %d", pixels[3], number_of(own) == number_of(theirs));
    pixels[4] = 0xff010203;
    AHardwareBuffer_unlock(theirs, NULL);
    AHardwareBuffer_release(theirs);
    LOG("written there %08x", pixels_of(own)[4]);
    AHardwareBuffer_unlock(own, NULL);
    AHardwareBuffer_release(own);
    close(ends[0]);
    LOG("nobody sends %d", AHardwareBuffer_recvHandleFromUnixSocket(ends[1], &theirs) != 0);
    close(ends[1]);
}
