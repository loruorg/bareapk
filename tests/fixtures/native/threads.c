// Threads: locks, conditions, once, barriers, thread-local data and its destructors, atomics under load.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <semaphore.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { THREADS = 8, ROUNDS = 3000 };

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t filled = PTHREAD_COND_INITIALIZER, emptied = PTHREAD_COND_INITIALIZER;
static pthread_rwlock_t rw = PTHREAD_RWLOCK_INITIALIZER;
static pthread_once_t once = PTHREAD_ONCE_INIT;
static pthread_barrier_t barrier;
static pthread_key_t key;
static sem_t sem;
static long counter, guarded, initialized;
static atomic_long relaxed, ordered, destroyed;
static atomic_int flag8_ok;
static _Atomic unsigned char small;
// The widest number that the processor can change in one step.
#ifdef __SIZEOF_INT128__
typedef __int128 widest;
#define HALF 64
#else
typedef uint64_t widest;
#define HALF 32
#endif
static _Atomic widest wide;
static __thread int local = 5;
static __thread char big_local[1000];

static void init(void) { initialized++; }
static void destroy(void *p) { atomic_fetch_add(&destroyed, (long)p); }

static void *work(void *arg) {
    long id = (long)arg;
    pthread_once(&once, init);
    pthread_setspecific(key, (void *)(id + 1));
    local += (int)id;
    memset(big_local, (int)id, sizeof big_local);
    pthread_barrier_wait(&barrier);
    for (int i = 0; i < ROUNDS; i++) {
        pthread_mutex_lock(&lock);
        counter++;
        pthread_mutex_unlock(&lock);
        atomic_fetch_add_explicit(&relaxed, 1, memory_order_relaxed);
        atomic_fetch_add(&small, 1);
        long old = atomic_load(&ordered);
        while (!atomic_compare_exchange_weak(&ordered, &old, old + 3)) {}
        if (i % 16 == 0) {
            pthread_rwlock_wrlock(&rw);
            guarded += 2;
            pthread_rwlock_unlock(&rw);
            widest w = atomic_load(&wide);
            while (!atomic_compare_exchange_weak(&wide, &w, w + ((widest)1 << HALF) + 1)) {}
        } else {
            pthread_rwlock_rdlock(&rw);
            if (guarded % 2) abort();
            pthread_rwlock_unlock(&rw);
        }
        if (i % 64 == 0) {
            sem_wait(&sem);
            sem_post(&sem);
        }
    }
    int same = 1;
    for (size_t i = 0; i < sizeof big_local; i++) same &= big_local[i] == (char)id;
    atomic_fetch_add(&flag8_ok, same && local == 5 + id);
    return (void *)(id * id);
}

static void *quick(void *arg) { return arg; }

enum { SLOTS = 4, ITEMS = 5000 };
static int queue[SLOTS], head, tail, count;

static void *producer(void *arg) {
    (void)arg;
    for (int i = 0; i < ITEMS; i++) {
        pthread_mutex_lock(&lock);
        while (count == SLOTS) pthread_cond_wait(&emptied, &lock);
        queue[tail++ % SLOTS] = i;
        count++;
        pthread_cond_signal(&filled);
        pthread_mutex_unlock(&lock);
    }
    return NULL;
}

// A thread that the program makes itself. The library does not know it, and it has the data of its maker.
static atomic_int own_number, own_wrong;
static char own_stack[65536] __attribute__((aligned(16)));

static int own_thread(void *arg) {
    int number = (int)syscall(SYS_gettid), wrong = 0;
    for (int i = 0; i < 1000; i++) wrong += syscall(SYS_gettid) != number || getppid() != *(pid_t *)arg;
    atomic_store(&own_wrong, wrong);
    atomic_store(&own_number, number);
    return 0;
}

int main(void) {
    pthread_key_create(&key, destroy);
    pthread_barrier_init(&barrier, NULL, THREADS);
    sem_init(&sem, 0, 2);
    pthread_t t[THREADS];
    for (long i = 0; i < THREADS; i++) if (pthread_create(&t[i], NULL, work, (void *)i)) abort();
    long sum = 0;
    for (int i = 0; i < THREADS; i++) {
        void *r;
        pthread_join(t[i], &r);
        sum += (long)r;
    }
    widest w = atomic_load(&wide);
    printf("%ld %ld %ld %ld %ld %d %ld %ld\n", sum, counter, guarded, atomic_load(&relaxed), atomic_load(&ordered), atomic_load(&small), (long)w, (long)(w >> HALF));
    printf("once %ld destroyed %ld local ok %d main %d\n", initialized, atomic_load(&destroyed), atomic_load(&flag8_ok), local);

    pthread_t p;
    pthread_create(&p, NULL, producer, NULL);
    long total = 0;
    for (int i = 0; i < ITEMS; i++) {
        pthread_mutex_lock(&lock);
        while (count == 0) pthread_cond_wait(&filled, &lock);
        total += queue[head++ % SLOTS];
        count--;
        pthread_cond_signal(&emptied);
        pthread_mutex_unlock(&lock);
    }
    pthread_join(p, NULL);
    printf("queue %ld\n", total);

    struct timespec until;
    clock_gettime(CLOCK_REALTIME, &until);
    until.tv_nsec += 5000000;
    if (until.tv_nsec >= 1000000000) { until.tv_sec++; until.tv_nsec -= 1000000000; }
    pthread_mutex_lock(&lock);
    printf("%s\n", pthread_cond_timedwait(&filled, &lock, &until) == ETIMEDOUT ? "timed out" : "?");
    pthread_mutexattr_t attr;
    pthread_mutexattr_init(&attr);
    pthread_mutexattr_settype(&attr, PTHREAD_MUTEX_RECURSIVE);
    pthread_mutex_t again;
    pthread_mutex_init(&again, &attr);
    printf("%d %d %d\n", pthread_mutex_lock(&again), pthread_mutex_lock(&again), pthread_mutex_unlock(&again));
    // Many short threads, so that stacks are used again.
    for (int i = 0; i < 200; i++) {
        pthread_t s;
        pthread_attr_t a;
        pthread_attr_init(&a);
        pthread_attr_setstacksize(&a, 65536);
        if (pthread_create(&s, &a, quick, NULL)) abort();
        pthread_join(s, NULL);
    }
    pid_t parent = getppid();
    int flags = CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD | CLONE_SYSVSEM;
    int made = clone(own_thread, own_stack + sizeof own_stack, flags, &parent);
    for (int i = 0; i < 5000 && !atomic_load(&own_number); i++) usleep(1000);
    printf("own thread %d wrong %d\n", made > 0 && made == atomic_load(&own_number), atomic_load(&own_wrong));
    puts("end");
    return 0;
}
