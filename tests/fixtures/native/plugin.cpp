// A library that programs load while they run.
#include <stdexcept>
#include <stdio.h>

extern "C" int host_value(int);

static int started;
__attribute__((constructor)) static void first() { started = 1; }
struct Object {
    int value;
    Object() : value(started + 10) {}
    ~Object() { puts("plugin object gone"); }
} object;

thread_local int per_thread = 77;
thread_local Object lazy;

extern "C" int plugin_add(int a, int b) { return a + b + object.value; }
extern "C" int plugin_calls_host(int a) { return host_value(a) * 2; }
extern "C" int *plugin_tls() { return &per_thread; }
extern "C" int plugin_lazy() { return lazy.value; }
extern "C" void plugin_throw() { throw std::logic_error("from the plugin"); }
extern "C" const char plugin_text[] = "data of the plugin";
