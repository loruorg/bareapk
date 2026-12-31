// Timers of POSIX: each way to tell the program, periods, missed ends and errors.
#include <errno.h>
#include <pthread.h>
#include <semaphore.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

static volatile sig_atomic_t count, value, is_timer;
static sem_t told;
static volatile int told_value;

static void handler(int number, siginfo_t *info, void *context) {
    (void)number, (void)context;
    count++;
    value = info->si_value.sival_int;
    is_timer = info->si_code == SI_TIMER;
}

static void on_thread(union sigval v) {
    told_value = v.sival_int;
    sem_post(&told);
}

static struct itimerspec times(long first_ms, long period_ms) {
    struct itimerspec t = {{period_ms / 1000, period_ms % 1000 * 1000000}, {first_ms / 1000, first_ms % 1000 * 1000000}};
    return t;
}

static long left_ms(timer_t t) {
    struct itimerspec now;
    if (timer_gettime(t, &now)) return -1;
    return now.it_value.tv_sec * 1000 + (now.it_value.tv_nsec + 999999) / 1000000;
}

// Waits at most five seconds until the handler has run so often.
static int wait_for(int most) {
    for (int i = 0; i < 5000 && count < most; i++) usleep(1000);
    return count >= most;
}

int main(void) {
    timer_t t;
    struct sigevent e;
    struct itimerspec s, old;

    // A timer that tells nobody.
    memset(&e, 0, sizeof e);
    e.sigev_notify = SIGEV_NONE;
    printf("silent %d", timer_create(CLOCK_MONOTONIC, &e, &t));
    printf(" off %ld", left_ms(t));
    s = times(60000, 0);
    timer_settime(t, 0, &s, NULL);
    long left = left_ms(t);
    printf(" runs %d", left > 50000 && left <= 60000);
    s = times(1, 0);
    timer_settime(t, 0, &s, &old);
    printf(" before %d", old.it_value.tv_sec >= 50 && old.it_value.tv_sec <= 60);
    usleep(20000);
    printf(" over %ld", left_ms(t));
    printf(" gone %d", timer_delete(t));
    printf("\n");

    // A handler, again and again.
    struct sigaction a;
    memset(&a, 0, sizeof a);
    a.sa_sigaction = handler;
    a.sa_flags = SA_SIGINFO | SA_RESTART;
    sigaction(SIGUSR1, &a, NULL);
    e.sigev_notify = SIGEV_SIGNAL;
    e.sigev_signo = SIGUSR1;
    e.sigev_value.sival_int = 4711;
    printf("signal %d", timer_create(CLOCK_REALTIME, &e, &t));
    s = times(5, 5);
    timer_settime(t, 0, &s, NULL);
    printf(" came %d", wait_for(3));
    printf(" value %d from a timer %d", (int)value, (int)is_timer);
    s = times(0, 0);
    timer_settime(t, 0, &s, &old);
    printf(" period %ld", old.it_interval.tv_nsec / 1000000);
    usleep(20000);
    int now = count;
    usleep(30000);
    printf(" stops %d\n", now == count);
    timer_delete(t);

    // An absolute time that has passed already ends at once.
    count = 0;
    timer_create(CLOCK_MONOTONIC, &e, &t);
    s = times(1, 0);
    timer_settime(t, TIMER_ABSTIME, &s, NULL);
    printf("absolute %d", wait_for(1));
    usleep(20000);
    printf(" once %d\n", count == 1);
    timer_delete(t);

    // Without an event it is SIGALRM.
    count = 0;
    sigaction(SIGALRM, &a, NULL);
    timer_create(CLOCK_MONOTONIC, NULL, &t);
    s = times(1, 0);
    timer_settime(t, 0, &s, NULL);
    printf("alarm %d\n", wait_for(1));
    timer_delete(t);

    // The older timer, which each process has once.
    count = 0;
    struct itimerval often = {{0, 3000}, {0, 3000}}, off = {{0, 0}, {0, 0}}, was;
    printf("itimer %d", setitimer(ITIMER_REAL, &often, NULL));
    printf(" came %d", wait_for(3));
    getitimer(ITIMER_REAL, &was);
    printf(" every %ld", (long)was.it_interval.tv_usec);
    setitimer(ITIMER_REAL, &off, &was);
    printf(" was %ld", (long)was.it_interval.tv_usec);
    usleep(10000);
    now = count;
    usleep(20000);
    printf(" stops %d", now == count);
    count = 0;
    alarm(1);
    printf(" alarm %d\n", wait_for(1));

    // Ends that nobody takes are counted, and there is one signal for all of them.
    sigset_t set;
    sigemptyset(&set);
    sigaddset(&set, SIGUSR1);
    pthread_sigmask(SIG_BLOCK, &set, NULL);
    timer_create(CLOCK_MONOTONIC, &e, &t);
    s = times(5, 5);
    timer_settime(t, 0, &s, NULL);
    usleep(200000);
    siginfo_t info;
    struct timespec limit = {5, 0};
    int got = sigtimedwait(&set, &info, &limit);
    printf("missed %d %d %d %d\n", got == SIGUSR1, info.si_code == SI_TIMER, info.si_value.sival_int, info.si_overrun >= 5);
    timer_delete(t);
    limit.tv_sec = 0;
    while (sigtimedwait(&set, &info, &limit) > 0) {}
    pthread_sigmask(SIG_UNBLOCK, &set, NULL);

    // A function on a thread that the C library makes.
    sem_init(&told, 0, 0);
    e.sigev_notify = SIGEV_THREAD;
    e.sigev_notify_function = on_thread;
    e.sigev_value.sival_int = 42;
    printf("thread %d", timer_create(CLOCK_MONOTONIC, &e, &t));
    s = times(2, 2);
    timer_settime(t, 0, &s, NULL);
    for (int i = 0; i < 3; i++) sem_wait(&told);
    printf(" told %d", told_value);
    printf(" gone %d\n", timer_delete(t));

    e.sigev_notify = SIGEV_SIGNAL;
    e.sigev_signo = 99;
    int bad = timer_create(CLOCK_MONOTONIC, &e, &t);
    printf("bad signal %d %s\n", bad, strerror(errno));
    e.sigev_signo = SIGUSR1;
    bad = timer_create(77, &e, &t);
    printf("bad clock %d %s\n", bad, strerror(errno));
    return 0;
}
