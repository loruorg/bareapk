// Floating point: functions, conversions, rounding modes, exceptions, special values.
#include <fenv.h>
#include <float.h>
#include <inttypes.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

#pragma STDC FENV_ACCESS ON

static uint64_t bits(double d) {
    uint64_t u;
    memcpy(&u, &d, 8);
    return u;
}
static uint32_t bitsf(float f) {
    uint32_t u;
    memcpy(&u, &f, 4);
    return u;
}

static uint64_t h = 14695981039346656037ull;
static void mix(uint64_t v) { h = (h ^ v) * 1099511628211ull; }

int main(void) {
    volatile double values[] = {0.0, -0.0, 1.0, -1.5, 0.1, 1e300, -1e-300, 5e-324, INFINITY, -INFINITY, NAN, 123456789.125, 2.5, 3.5, -2.5, 1e19, 4294967296.5};
    int n = sizeof values / sizeof *values;
    for (int i = 0; i < n; i++) {
        double x = values[i];
        for (int k = 0; k < n; k++) {
            double y = values[k];
            mix(bits(x + y)); mix(bits(x * y)); mix(bits(x - y)); mix(bits(x / y));
            mix(bits(fmin(x, y))); mix(bits(fmax(x, y))); mix(bits(copysign(x, y)));
            mix((uint64_t)((x < y) | (x <= y) << 1 | (x == y) << 2 | (x != y) << 3 | isunordered(x, y) << 4));
            mix(bitsf((float)x + (float)y)); mix(bitsf((float)x * (float)y));
        }
        mix((uint64_t)(int64_t)x); mix((uint32_t)(int32_t)x); mix((uint64_t)x); mix((uint32_t)x);
        mix(bits(rint(x))); mix(bits(floor(x))); mix(bits(ceil(x))); mix(bits(trunc(x))); mix(bits(round(x)));
        mix((uint64_t)lrint(x)); mix((uint64_t)llround(x)); mix(bitsf((float)x)); mix(bits(sqrt(x)));
        mix(fpclassify(x)); mix(signbit(x) != 0);
    }
    printf("arithmetic %016" PRIx64 "\n", h);

    printf("%.12g %.12g %.12g %.12g\n", sin(1.0), cos(2.0), tan(0.5), atan2(1, -2));
    printf("%.12g %.12g %.12g %.12g\n", exp(1.5), log(10), log2(10), pow(2.5, 3.5));
    printf("%.12g %.12g %.12g %.12g\n", sinh(1), acosh(3), cbrt(27.5), hypot(3, 4));
    printf("%.7g %.7g %.7g %.7g\n", sinf(1.0f), expf(1.5f), powf(2.5f, 3.5f), logf(7.0f));
    printf("%.12g %.12g %.12g\n", fmod(10.5, 3), remainder(10.5, 3), fma(1e16, 1.0000000001, -1e16));
    printf("%.12g %.12g\n", tgamma(4.5), erf(0.5));

    int modes[] = {FE_TONEAREST, FE_UPWARD, FE_DOWNWARD, FE_TOWARDZERO};
    volatile double one = 1, three = 3, tiny = 1e-300;
    for (int i = 0; i < 4; i++) {
        fesetround(modes[i]);
        printf("mode %d: %016" PRIx64 " %016" PRIx64 " %.1f %.1f %08x\n", i, bits(one / three), bits(-one / three),
               rint(2.5), rint(-2.5), bitsf((float)(one / three)));
    }
    fesetround(FE_TONEAREST);
    int flags[] = {FE_DIVBYZERO, FE_INVALID, FE_OVERFLOW, FE_UNDERFLOW, FE_INEXACT};
    volatile double zero = 0, huge = DBL_MAX, r;
    for (int i = 0; i < 6; i++) {
        feclearexcept(FE_ALL_EXCEPT);
        switch (i) {
            case 0: r = one / zero; break;
            case 1: r = zero / zero; break;
            case 2: r = huge * 2; break;
            case 3: r = tiny * tiny; break;
            case 4: r = one / three; break;
            case 5: r = one + one; break;
        }
        printf("flags");
        for (int k = 0; k < 5; k++) printf(" %d", fetestexcept(flags[k]) != 0);
        printf("\n");
    }
    (void)r;

    // Half precision and integers of all sizes.
    volatile __fp16 half = 1.0f / 3;
    printf("%.7g ", (float)half);
    volatile uint64_t big = 0xfffffffffffffbffull;
    volatile int64_t minus = INT64_MIN + 1;
    printf("%.17g %.9g %.17g\n", (double)big, (float)big, (double)minus);
    long double q = 1.0L / 3;
    printf("%.30Lf %.20Lg\n", q, sqrtl(2.0L));
    double sum = 0;
    for (int i = 1; i <= 100000; i++) sum += 1.0 / i / i;
    printf("%.15g\n", sum);
    return 0;
}
