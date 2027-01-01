#include <android/log.h>
#include <android/sharedmem.h>
#include <linux/ashmem.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

#define LOG(...) __android_log_print(ANDROID_LOG_INFO, "Machine", __VA_ARGS__)

// Memory that others may only read. They ask the kernel for it.
void share_memory(void) {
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
