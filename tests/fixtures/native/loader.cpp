// Libraries that are loaded while the program runs: symbols, constructors, thread-local data, exceptions across borders.
#include <dlfcn.h>
#include <link.h>
#include <pthread.h>
#include <stdexcept>
#include <stdio.h>
#include <string.h>

extern "C" __attribute__((visibility("default"))) int host_value(int x) { return x + 1000; }

static int visit(struct dl_phdr_info *i, size_t, void *data) {
    if (i->dlpi_name && strstr(i->dlpi_name, "libplugin.so")) ++*(int *)data;
    return 0;
}

static void *thread(void *arg) {
    auto tls = (int *(*)())arg;
    int before = *tls();
    *tls() = 5;
    return (void *)(long)before;
}

// The linker of Android 7, which 32-bit programs have here, unloads a library whose thread-local objects still live.
#ifdef __LP64__
#define KEEP 0
#else
#define KEEP RTLD_NODELETE
#endif

int main() {
    void *h = dlopen("libplugin.so", RTLD_NOW | KEEP);
    if (!h) {
        printf("%s\n", dlerror());
        return 1;
    }
    auto add = (int (*)(int, int))dlsym(h, "plugin_add");
    auto back = (int (*)(int))dlsym(h, "plugin_calls_host");
    auto tls = (int *(*)())dlsym(h, "plugin_tls");
    printf("%d %d %d %s\n", add(1, 2), back(5), *tls(), (const char *)dlsym(h, "plugin_text"));
    *tls() = 6;
    pthread_t t;
    void *r;
    pthread_create(&t, nullptr, thread, (void *)tls);
    pthread_join(t, &r);
    printf("tls %ld %d\n", (long)r, *tls());
    printf("lazy %d\n", ((int (*)())dlsym(h, "plugin_lazy"))());
    try {
        ((void (*)())dlsym(h, "plugin_throw"))();
    } catch (const std::logic_error &e) { printf("caught: %s\n", e.what()); }
    Dl_info info;
    printf("%d %s\n", dladdr((void *)add, &info) != 0, info.dli_sname);
    int count = 0;
    dl_iterate_phdr(visit, &count);
    printf("listed %d\n", count);
    printf("%d\n", dlsym(h, "not_there") == nullptr);
    printf("%s\n", strstr(dlerror(), "undefined symbol: not_there") ? "right text" : "wrong text");
    printf("%d\n", dlopen("libnothing.so", RTLD_NOW) == nullptr);
    printf("%s\n", strstr(dlerror(), "library \"libnothing.so\" not found") ? "right text" : "wrong text");
    printf("close %d\n", dlclose(h));
    puts("end");
}
