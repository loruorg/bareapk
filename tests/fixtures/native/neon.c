// Vector code: intrinsics of many kinds over pseudo random data, with a checksum for each group.
#include <arm_neon.h>
#include <inttypes.h>
#include <stdio.h>
#include <string.h>

static uint32_t seed = 12345;
static uint32_t next(void) { return seed = seed * 1664525 + 1013904223; }

static uint64_t h;
static void add(const void *p, size_t n) {
    const uint8_t *b = p;
    for (size_t i = 0; i < n; i++) h = (h ^ b[i]) * 1099511628211ull;
}
#define PUT(v) do { __typeof__(v) x_ = (v); add(&x_, sizeof x_); } while (0)
static void done(const char *name) { printf("%-10s %016" PRIx64 "\n", name, h); h = 14695981039346656037ull; }

int main(void) {
    static uint8_t data[4096];
    for (int i = 0; i < 4096; i++) data[i] = (uint8_t)(next() >> 13);
    done("start");
    for (int i = 0; i + 64 <= 4096; i += 16) {
        uint8x16_t a = vld1q_u8(data + i), b = vld1q_u8(data + i + 16);
        PUT(vaddq_u8(a, b)); PUT(vqsubq_u8(a, b)); PUT(vabdq_u8(a, b)); PUT(vmaxq_u8(a, b)); PUT(vrhaddq_u8(a, b));
        PUT(vcgtq_u8(a, b)); PUT(vbslq_u8(a, b, vrev64q_u8(a))); PUT(vextq_u8(a, b, 5)); PUT(vqtbl1q_u8(a, vandq_u8(b, vdupq_n_u8(31))));
        PUT(vzip1q_u8(a, b)); PUT(vuzp2q_u8(a, b)); PUT(vtrn1q_u8(a, b)); PUT(vcntq_u8(a)); PUT(vmull_u8(vget_low_u8(a), vget_low_u8(b)));
        PUT(vpaddlq_u8(a)); PUT(vaddlvq_u8(a)); PUT(vmaxvq_u8(b)); PUT(vshrn_n_u16(vreinterpretq_u16_u8(a), 5));
    }
    done("bytes");
    for (int i = 0; i + 64 <= 4096; i += 16) {
        int16x8_t a = vreinterpretq_s16_u8(vld1q_u8(data + i)), b = vreinterpretq_s16_u8(vld1q_u8(data + i + 16));
        PUT(vqaddq_s16(a, b)); PUT(vqdmulhq_s16(a, b)); PUT(vqrdmulhq_lane_s16(a, vget_low_s16(b), 2)); PUT(vmlal_s16(vmull_high_s16(a, b), vget_low_s16(a), vget_low_s16(b)));
        PUT(vqmovn_s32(vmull_s16(vget_low_s16(a), vget_low_s16(b)))); PUT(vqmovun_s16(a)); PUT(vshlq_s16(a, vshrq_n_s16(b, 11)));
        PUT(vrshrq_n_s16(a, 3)); PUT(vsraq_n_s16(a, b, 4)); PUT(vsliq_n_s16(a, b, 7)); PUT(vpaddq_s16(a, b)); PUT(vaddvq_s16(a)); PUT(vabsq_s16(b));
    }
    done("shorts");
    for (int i = 0; i + 64 <= 4096; i += 16) {
        int32x4_t a = vreinterpretq_s32_u8(vld1q_u8(data + i)), b = vreinterpretq_s32_u8(vld1q_u8(data + i + 16));
        PUT(vmlaq_s32(a, a, b)); PUT(vmulq_laneq_s32(a, b, 3)); PUT(vqshlq_s32(a, vandq_s32(b, vdupq_n_s32(15)))); PUT(vclzq_s32(a));
        PUT(vmull_high_s32(a, b)); PUT(vqdmull_s32(vget_low_s32(a), vget_low_s32(b))); PUT(vcltzq_s32(a)); PUT(vtstq_s32(a, b));
        int64x2_t c = vreinterpretq_s64_s32(a), d = vreinterpretq_s64_s32(b);
        PUT(vaddq_s64(c, d)); PUT(vcgtq_s64(c, d)); PUT(vshrq_n_s64(c, 9)); PUT(vpaddd_s64(d)); PUT(vmovn_s64(c)); PUT(vaddw_s32(c, vget_low_s32(b)));
        PUT(vdotq_s32(a, vreinterpretq_s8_s32(a), vreinterpretq_s8_s32(b)));
    }
    done("words");
    static float f[1024];
    for (int i = 0; i < 1024; i++) f[i] = (float)(int32_t)next() / (float)(1 << (next() >> 27));
    for (int i = 0; i + 8 <= 1024; i += 4) {
        float32x4_t a = vld1q_f32(f + i), b = vld1q_f32(f + i + 4);
        PUT(vaddq_f32(a, b)); PUT(vfmaq_f32(a, a, b)); PUT(vfmsq_laneq_f32(a, a, b, 1)); PUT(vdivq_f32(a, b)); PUT(vsqrtq_f32(vabsq_f32(a)));
        PUT(vmaxq_f32(a, b)); PUT(vminnmq_f32(a, b)); PUT(vcgeq_f32(a, b)); PUT(vcvtq_s32_f32(a)); PUT(vcvtaq_u32_f32(b)); PUT(vcvtq_n_f32_s32(vreinterpretq_s32_f32(a), 7));
        PUT(vrndnq_f32(a)); PUT(vrndmq_f32(a)); PUT(vrecpeq_f32(a)); PUT(vrecpsq_f32(a, b)); PUT(vrsqrteq_f32(vabsq_f32(b))); PUT(vpaddq_f32(a, b)); PUT(vmaxvq_f32(a));
        float64x2_t c = vcvt_f64_f32(vget_low_f32(a)), d = vcvt_high_f64_f32(b);
        PUT(vmulq_f64(c, d)); PUT(vfmaq_f64(c, c, d)); PUT(vcvt_f32_f64(vdivq_f64(c, d))); PUT(vcvtq_s64_f64(c)); PUT(vaddvq_f64(d)); PUT(vcvt_f16_f32(a));
    }
    done("floats");
    for (int i = 0; i + 64 <= 4096; i += 32) {
        uint8x16x3_t t = vld3q_u8(data + i);
        uint8_t out[64];
        vst3q_u8(out, t);
        add(out, 48);
        uint16x4x4_t q = vld4_u16((uint16_t *)(data + i));
        vst4_u16((uint16_t *)out, q);
        add(out, 32);
        uint8x16x2_t p = vld2q_u8(data + i);
        p.val[0] = vld1q_lane_u8(data + i + 3, p.val[0], 9);
        vst2q_u8(out, p);
        add(out, 32);
        PUT(vld1q_dup_u32((uint32_t *)(data + i + 4)));
        uint8x16x4_t w = vld1q_u8_x4(data + i);
        PUT(vqtbl4q_u8(w, vshrq_n_u8(w.val[1], 2)));
        PUT(vqtbx2q_u8(w.val[0], (uint8x16x2_t){{w.val[2], w.val[3]}}, w.val[1]));
        vst1q_lane_u16((uint16_t *)out, vreinterpretq_u16_u8(w.val[2]), 5);
        add(out, 2);
    }
    done("structures");
    return 0;
}
