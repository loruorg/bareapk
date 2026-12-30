// Speed of typical code. Each part prints a checksum, and with an argument also its time.
#include <inttypes.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1e3 + t.tv_nsec / 1e6;
}

struct node { struct node *next; int key, value; };

static uint32_t lists(int rounds) {
    enum { N = 1000 };
    static struct node nodes[N];
    uint32_t sum = 0;
    for (int r = 0; r < rounds; r++) {
        for (int i = 0; i < N; i++) nodes[i] = (struct node){&nodes[(i * 7 + 1) % N], i, r};
        struct node *p = nodes, *prev = NULL;
        for (int i = 0; i < N * 4; i++) {
            if (p->key % 3 == 0) sum += (uint32_t)p->key;
            else sum ^= (uint32_t)p->value;
            struct node *next = p->next;
            p->next = prev ? prev : next;
            prev = p;
            p = next;
        }
    }
    return sum;
}

static uint32_t matrix(int rounds) {
    enum { N = 64 };
    static int a[N][N], b[N][N], c[N][N];
    for (int i = 0; i < N; i++) for (int k = 0; k < N; k++) { a[i][k] = i * k + 1; b[i][k] = i - k; }
    for (int r = 0; r < rounds; r++) {
        for (int i = 0; i < N; i++)
            for (int j = 0; j < N; j++) {
                int s = r;
                for (int k = 0; k < N; k++) s += a[i][k] * b[k][j];
                c[i][j] = s;
            }
        a[r % N][3] ^= c[5][r % N];
    }
    uint32_t h = 0;
    for (int i = 0; i < N; i++) for (int k = 0; k < N; k++) h = h * 31 + (uint32_t)c[i][k];
    return h;
}

static uint32_t states(int rounds) {
    static const char text[] = "5012 -34 +7.25 0x1f abc 1e10 -9.5e-3 .. +a 77,3 0 -0 4.";
    uint32_t counts[8] = {0};
    for (int r = 0; r < rounds; r++) {
        int s = 0;
        for (const char *p = text; *p; p++) {
            char c = *p;
            switch (s) {
                case 0: s = c == ' ' ? 0 : c == '+' || c == '-' ? 1 : c >= '0' && c <= '9' ? 2 : c == '.' ? 3 : 7; break;
                case 1: s = c >= '0' && c <= '9' ? 2 : c == '.' ? 3 : 7; break;
                case 2: s = c >= '0' && c <= '9' ? 2 : c == '.' ? 3 : c == 'e' ? 4 : c == ' ' ? 0 : 7; break;
                case 3: s = c >= '0' && c <= '9' ? 3 : c == 'e' ? 4 : c == ' ' ? 0 : 7; break;
                case 4: s = c == '+' || c == '-' ? 5 : c >= '0' && c <= '9' ? 6 : 7; break;
                case 5: case 6: s = c >= '0' && c <= '9' ? 6 : c == ' ' ? 0 : 7; break;
                default: s = c == ' ' ? 0 : 7;
            }
            counts[s]++;
        }
        counts[r & 7] ^= (uint32_t)r;
    }
    uint32_t h = 0;
    for (int i = 0; i < 8; i++) h = h * 131 + counts[i];
    return h;
}

static uint32_t crc(int rounds) {
    uint32_t c = 0xffffffff;
    for (int r = 0; r < rounds; r++) {
        c ^= (uint32_t)(r & 255);
        for (int k = 0; k < 8; k++) c = c >> 1 ^ (0xedb88320 & -(c & 1));
    }
    return c;
}

static double bodies(int steps) {
    enum { N = 5 };
    static const double start[N][7] = {
        {0, 0, 0, 0, 0, 0, 39.47}, {4.84, -1.16, -0.10, 0.60, 2.81, -0.02, 0.037}, {8.34, 4.12, -0.4, -1.01, 1.82, 0.008, 0.011},
        {12.89, -15.11, -0.22, 1.08, 0.86, -0.01, 0.0017}, {15.37, -25.9, 0.179, 0.979, 0.594, -0.034, 0.002}};
    double b[N][7];
    memcpy(b, start, sizeof b);
    for (int s = 0; s < steps; s++) {
        for (int i = 0; i < N; i++)
            for (int j = i + 1; j < N; j++) {
                double dx = b[i][0] - b[j][0], dy = b[i][1] - b[j][1], dz = b[i][2] - b[j][2];
                double d2 = dx * dx + dy * dy + dz * dz, mag = 0.01 / (d2 * sqrt(d2));
                b[i][3] -= dx * b[j][6] * mag; b[i][4] -= dy * b[j][6] * mag; b[i][5] -= dz * b[j][6] * mag;
                b[j][3] += dx * b[i][6] * mag; b[j][4] += dy * b[i][6] * mag; b[j][5] += dz * b[i][6] * mag;
            }
        for (int i = 0; i < N; i++) for (int k = 0; k < 3; k++) b[i][k] += 0.01 * b[i][k + 3];
    }
    return b[0][0] + b[4][1];
}

static uint32_t floats(int rounds) {
    static float x[4096], y[4096];
    for (int i = 0; i < 4096; i++) { x[i] = (float)i * 0.25f; y[i] = 1.0f / (float)(i + 1); }
    for (int r = 0; r < rounds; r++)
        for (int i = 0; i < 4096; i++) y[i] = y[i] * 0.99f + x[i] * 0.01f;
    float s = 0;
    for (int i = 0; i < 4096; i += 64) s += y[i];
    uint32_t u;
    memcpy(&u, &s, 4);
    return u;
}

__attribute__((noinline)) static int fib(int n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }

static int by_key(const void *a, const void *b) { return *(const int *)a - *(const int *)b; }
static uint32_t sorting(int rounds) {
    static int v[2000];
    uint32_t h = 1, x = 99;
    for (int r = 0; r < rounds; r++) {
        for (int i = 0; i < 2000; i++) { x = x * 1103515245 + 12345; v[i] = (int)(x >> 8 & 0xffff); }
        qsort(v, 2000, sizeof *v, by_key);
        h = h * 33 + (uint32_t)v[1000];
    }
    return h;
}

static uint32_t strings(int rounds) {
    char a[256], b[256];
    uint32_t h = 0;
    for (int r = 0; r < rounds; r++) {
        int n = snprintf(a, sizeof a, "item %d of %s: %x", r, "the list", r * 77);
        char *p = malloc((size_t)n + 1);
        memcpy(p, a, (size_t)n + 1);
        strcpy(b, p);
        h = h * 31 + (uint32_t)strlen(b) + (uint32_t)(strchr(b, ':') - b) + (uint32_t)atoi(b + 5);
        free(p);
    }
    return h;
}

int main(int argc, char **argv) {
    int scale = argc > 1 ? atoi(argv[1]) : 1;
    int timed = argc > 1;
#define RUN(name, format, call) do { double t = now(); __typeof__(call) r = call; t = now() - t; \
    printf("%-8s " format, name, r); if (timed) printf("  %.1f ms", t); printf("\n"); fflush(stdout); } while (0)
    RUN("lists", "%u", lists(50 * scale));
    RUN("matrix", "%u", matrix(4 * scale));
    RUN("states", "%u", states(3000 * scale));
    RUN("crc", "%u", crc(20000 * scale));
    RUN("bodies", "%.12g", bodies(2000 * scale));
    RUN("floats", "%u", floats(50 * scale));
    RUN("calls", "%d", fib(20 + (scale > 1 ? 10 : 0)));
    RUN("sorting", "%u", sorting(5 * scale));
    RUN("strings", "%u", strings(500 * scale));
    return 0;
}
