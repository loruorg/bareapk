// Signals: handlers, masks, other stacks, faults that a program survives, jumps out of handlers.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <ucontext.h>
#include <unistd.h>

#if defined(__aarch64__)
#define ILLEGAL ".inst 0x00000000"
#define BREAK "brk #0xf000"
#elif defined(__x86_64__)
#define ILLEGAL "ud2"
#define BREAK "int3"
#else
#define ILLEGAL ".inst.n 0xde00"
#define BREAK ".inst.n 0xde01"
#endif

// With 32 bits, a set of signals has no room for those from 32 on.
#ifdef __LP64__
#define WAITED_FOR (SIGRTMIN + 3)
#else
#define WAITED_FOR SIGPWR
#endif

static sigjmp_buf back;
static volatile sig_atomic_t seen, on_other_stack;
static char other_stack[65536];
static void *volatile fault_address;

static void jump(int s, siginfo_t *info, void *c) {
    (void)c;
    fault_address = info->si_addr;
    int here;
    on_other_stack = (char *)&here > other_stack && (char *)&here < other_stack + sizeof other_stack;
    seen = s;
    siglongjmp(back, 1);
}

// Skips the instruction that has faulted and gives it a result.
static void repair(int s, siginfo_t *info, void *context) {
    (void)info;
    ucontext_t *c = context;
#if defined(__aarch64__)
    c->uc_mcontext.regs[0] = 4711;
    c->uc_mcontext.pc += 4;
#elif defined(__x86_64__)
    c->uc_mcontext.gregs[REG_RAX] = 4711;
    c->uc_mcontext.gregs[REG_RIP] += 3;
#else
    c->uc_mcontext.arm_r0 = 4711;
    c->uc_mcontext.arm_pc += 4;
#endif
    seen = s;
}

static void note(int s) { seen = seen * 100 + s; }

__attribute__((noinline)) static long read_bad(long *p) {
#if defined(__aarch64__)
    register long r asm("x0") = (long)p;
    asm volatile("ldr x0, [x0]" : "+r"(r));
#elif defined(__x86_64__)
    register long r asm("rax") = (long)p;
    asm volatile("mov (%%rax), %%rax" : "+r"(r));
#else
    register long r asm("r0") = (long)p;
    asm volatile("ldr.w r0, [r0]" : "+r"(r));
#endif
    return r;
}

static void *sleeper(void *arg) {
    sigset_t *set = arg;
    int s;
    sigwait(set, &s);
    return (void *)(long)s;
}

static int deep(int n) {
    volatile char room[4096];
    room[0] = (char)n;
    return deep(n + 1) + room[0];
}

static volatile int is_over, heard;
static void hear(int s) { heard = s; }

// A system call in the code of the program itself, as the C library would make it.
static long own_getpid(void) {
#if defined(__aarch64__)
    register long r asm("x0");
    register long n asm("x8") = SYS_getpid;
    asm volatile("svc 0" : "=r"(r) : "r"(n) : "memory");
    return r;
#elif defined(__x86_64__)
    long r;
    asm volatile("syscall" : "=a"(r) : "a"(SYS_getpid) : "rcx", "r11", "memory");
    return r;
#else
    return syscall(SYS_getpid);
#endif
}

// Asks the kernel again and again while signals come. Nothing may be lost between a call and a handler.
static void *ask(void *arg) {
    long pid = getpid(), wrong = 0;
    while (!is_over) wrong += (syscall(SYS_getpid) != pid) + (own_getpid() != pid);
    return (void *)wrong;
}

struct both { pthread_t thread; int pipe; };

int main(void) {
    jmp_buf plain;
    volatile int count = 0;
    int r = setjmp(plain);
    if (r < 3) {
        count += 10;
        longjmp(plain, r + 1);
    }
    printf("setjmp %d %d\n", r, count);

    stack_t st = {.ss_sp = other_stack, .ss_size = sizeof other_stack};
    sigaltstack(&st, NULL);
    struct sigaction a;
    memset(&a, 0, sizeof a);
    a.sa_sigaction = jump;
    a.sa_flags = SA_SIGINFO | SA_ONSTACK;
    sigaction(SIGSEGV, &a, NULL);
    sigaction(SIGBUS, &a, NULL);
    sigaction(SIGILL, &a, NULL);
    sigaction(SIGTRAP, &a, NULL);
    for (int i = 0; i < 3; i++) {
        if (!sigsetjmp(back, 1)) read_bad((long *)(uintptr_t)(0x1000 * (i + 1)));
        printf("fault %d at %p other stack %d\n", (int)seen, fault_address, (int)on_other_stack);
    }
    char *page = mmap(NULL, 4096, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (!sigsetjmp(back, 1)) page[5] = 1;
    printf("write %d %d\n", (int)seen, (int)((char *)fault_address - page));
    if (!sigsetjmp(back, 1)) asm volatile(ILLEGAL);
    printf("illegal %d\n", (int)seen);
    if (!sigsetjmp(back, 1)) asm volatile(BREAK);
    printf("trap %d\n", (int)seen);
    if (!sigsetjmp(back, 1)) printf("%d", deep(0));
    printf("overflow %d other stack %d\n", (int)seen, (int)on_other_stack);

    a.sa_sigaction = repair;
    a.sa_flags = SA_SIGINFO;
    sigaction(SIGSEGV, &a, NULL);
    printf("repaired %ld\n", read_bad((long *)16));

    signal(SIGUSR1, note);
    signal(SIGUSR2, note);
    seen = 0;
    sigset_t set, old;
    sigemptyset(&set);
    sigaddset(&set, SIGUSR1);
    sigprocmask(SIG_BLOCK, &set, &old);
    raise(SIGUSR1);
    raise(SIGUSR2);
    printf("blocked %d ", (int)seen);
    sigset_t pending;
    sigpending(&pending);
    printf("%d ", sigismember(&pending, SIGUSR1));
    sigprocmask(SIG_SETMASK, &old, NULL);
    printf("%d\n", (int)seen);
    signal(SIGUSR1, SIG_IGN);
    kill(getpid(), SIGUSR1);
    printf("ignored %d\n", (int)seen);

    pthread_t t;
    sigaddset(&set, WAITED_FOR);
    pthread_sigmask(SIG_BLOCK, &set, NULL);
    pthread_create(&t, NULL, sleeper, &set);
    usleep(2000);
    pthread_kill(t, WAITED_FOR);
    void *got;
    pthread_join(t, &got);
    printf("sigwait %d\n", (long)got == WAITED_FOR);

    signal(SIGUSR2, hear);
    pthread_create(&t, NULL, ask, NULL);
    for (int i = 0; i < 20000; i++) pthread_kill(t, SIGUSR2);
    is_over = 1;
    pthread_join(t, &got);
    printf("between calls %ld %d\n", (long)got, heard == SIGUSR2);

    // A handler ends a call that waits.
    memset(&a, 0, sizeof a);
    a.sa_handler = note;
    sigaction(SIGALRM, &a, NULL);
    int p[2];
    char b;
    if (pipe(p)) return 1;
    pthread_t self = pthread_self();
    extern void *poke(void *);
    pthread_create(&t, NULL, poke, &self);
    seen = 0;
    ssize_t n = read(p[0], &b, 1);
    printf("read %zd %s %d\n", n, strerror(errno), (int)seen);
    pthread_join(t, NULL);

    // With this flag, the call begins again behind the handler.
    a.sa_flags = SA_RESTART;
    sigaction(SIGALRM, &a, NULL);
    extern void *poke_and_write(void *);
    struct both both = {self, p[1]};
    pthread_create(&t, NULL, poke_and_write, &both);
    seen = 0;
    n = read(p[0], &b, 1);
    printf("read %zd %c %d\n", n, b, (int)seen);
    pthread_join(t, NULL);
    fflush(stdout);
    signal(SIGABRT, SIG_DFL);
    abort();
}

void *poke(void *arg) {
    usleep(5000);
    pthread_kill(*(pthread_t *)arg, SIGALRM);
    return NULL;
}

void *poke_and_write(void *arg) {
    struct both *both = arg;
    usleep(5000);
    pthread_kill(both->thread, SIGALRM);
    usleep(5000);
    write(both->pipe, "x", 1);
    return NULL;
}
