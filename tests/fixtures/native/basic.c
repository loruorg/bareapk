// Integer code, text formatting, and the functions of the C library that every program uses.
#include <ctype.h>
#include <errno.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wchar.h>

static uint64_t state = 88172645463325252ull;
static uint64_t next(void) {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    return state;
}

static int by_value(const void *a, const void *b) {
    uint32_t x = *(const uint32_t *)a, y = *(const uint32_t *)b;
    return x < y ? -1 : x > y;
}

// The upper half of a product with signs.
static uint64_t high(uint64_t a, uint64_t b) {
#ifdef __SIZEOF_INT128__
    return (uint64_t)(((__int128)(int64_t)a * (int64_t)b) >> 64);
#else
    uint64_t al = (uint32_t)a, ah = a >> 32, bl = (uint32_t)b, bh = b >> 32;
    uint64_t middle = al * bh + (al * bl >> 32), other = ah * bl + (uint32_t)middle;
    uint64_t r = ah * bh + (middle >> 32) + (other >> 32);
    return r - ((int64_t)a < 0 ? b : 0) - ((int64_t)b < 0 ? a : 0);
#endif
}

__attribute__((noinline)) static uint64_t mixed(uint64_t a, uint64_t b, uint32_t c) {
    uint64_t r = a / (b | 1) + a % (b | 1);
    r ^= (uint64_t)((int64_t)a / ((int64_t)b | 1));
    r += high(a, b);
    r = (r << (c & 63)) | (r >> (64 - (c & 63) & 63));
    r += __builtin_popcountll(a) + __builtin_clzll(b | 1) + __builtin_ctzll(a | 1ull << 63);
    r ^= __builtin_bswap64(a) + __builtin_bswap32(c) + __builtin_bitreverse64(b);
    return c & 1 ? r : ~r;
}

int main(void) {
    uint64_t sum = 0;
    for (int i = 0; i < 20000; i++) sum += mixed(next(), next(), (uint32_t)next());
    printf("mixed %016" PRIx64 "\n", sum);

    enum { N = 5000 };
    uint32_t *v = malloc(N * sizeof *v);
    for (int i = 0; i < N; i++) v[i] = (uint32_t)next();
    qsort(v, N, sizeof *v, by_value);
    uint64_t h = 0;
    for (int i = 0; i < N; i++) h = h * 31 + v[i];
    printf("sorted %016" PRIx64 " %u %u\n", h, v[0], v[N - 1]);
    free(v);

    printf("[%5d|%-5d|%05d|%+d|%x|%X|%#x|%o|%c|%%]\n", 42, 42, 42, 42, 255, 255, 255, 8, 'z');
    printf("[%10.3s|%-10s|%.0s|%s]\n", "abcdef", "ab", "gone", "end");
    printf("[%lld|%llu|%hhd|%hu|%zu|%jd]\n", INT64_MIN, UINT64_MAX, (char)200, (unsigned short)70000, sizeof(long), (intmax_t)-1);
    printf("[%f|%.2e|%g|%G|%a|%10.4f|%-8.1f|]\n", 1.5, 12345.678, 1e-5, 1e20, 1.0, 3.14159265, 2.25);
    printf("[%g %g %g %f]\n", 1.0 / 0.0, -1.0 / 0.0, 0.1 + 0.2, 1e15);

    char text[64];
    strcpy(text, "The quick brown fox");
    strcat(text, " jumps");
    printf("%zu %s %s %td\n", strlen(text), strstr(text, "brown"), strrchr(text, ' '), strchr(text, 'q') - text);
    for (char *p = text; *p; p++) *p = (char)toupper(*p);
    printf("%s %d %d\n", text, strcmp("abc", "abd") < 0, strncasecmp("HELLO", "help", 3));
    char *rest = text;
    for (char *w; (w = strtok_r(rest, " ", &rest));) printf("<%s>", w);
    printf("\n");

    for (int n = 0; n < 200; n += 7) {
        char a[256], b[256];
        for (int i = 0; i < 256; i++) a[i] = (char)(i * 7 + n);
        memset(b, 0xee, sizeof b);
        memcpy(b + n % 13, a + n % 5, n);
        memmove(b + 3, b, n);
        for (int i = 0; i < 256; i++) h = h * 131 + (unsigned char)b[i];
        h += (uint64_t)(memcmp(a, b, 100) > 0) + (memchr(a, n, 256) ? 1 : 0);
    }
    printf("memory %016" PRIx64 "\n", h);

    char *end;
    printf("%ld %s ", strtol("  -0x1fg", &end, 16), end);
    printf("%lu %.17g %.9g\n", strtoul("4000000000", NULL, 10), strtod("1e-320", NULL), strtof("3.4028236e38", NULL));
    errno = 0;
    long big = strtol("99999999999999999999", NULL, 10);
    printf("%ld %s\n", big, strerror(errno));
    int a, b;
    char word[16];
    printf("%d ", sscanf("12 -34 words", "%d %d %15s", &a, &b, word));
    printf("%d %d %s\n", a, b, word);

    time_t t = 1700000000;
    struct tm tm;
    gmtime_r(&t, &tm);
    strftime(text, sizeof text, "%Y-%m-%d %H:%M:%S %a %j", &tm);
    printf("%s %ld\n", text, (long)timegm(&tm));
    wchar_t wide[16];
    printf("%zu %zu\n", mbstowcs(wide, "h\xc3\xa9llo", 16), wcslen(wide));
    setenv("FIXTURE", "value", 1);
    printf("%s %s\n", getenv("FIXTURE"), getenv("NOT_THERE") ? "?" : "none");
    return 7;
}
