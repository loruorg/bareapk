// The instructions for AES, SHA-1, SHA-256, CRC-32 and carry-less multiplication.
#include <arm_acle.h>
#include <arm_neon.h>
#include <inttypes.h>
#include <stdio.h>
#include <sys/auxv.h>

static void show(const char *name, uint8x16_t v) {
    uint8_t b[16];
    vst1q_u8(b, v);
    printf("%s ", name);
    for (int i = 0; i < 16; i++) printf("%02x", b[i]);
    printf("\n");
}

int main(void) {
    printf("abilities %d\n", (getauxval(AT_HWCAP) & 0x1fb) == 0x1fb);
    uint8_t k[16], t[16];
    for (int i = 0; i < 16; i++) { k[i] = (uint8_t)(i * 17); t[i] = (uint8_t)(255 - i * 3); }
    uint8x16_t s = vld1q_u8(t), key = vld1q_u8(k);
    for (int i = 0; i < 9; i++) s = vaesmcq_u8(vaeseq_u8(s, key));
    show("aes", s);
    for (int i = 0; i < 9; i++) s = vaesimcq_u8(vaesdq_u8(s, key));
    show("aes back", s);

    uint32x4_t a = vreinterpretq_u32_u8(s), b = vreinterpretq_u32_u8(key), w = vaddq_u32(a, b);
    uint32x4_t x = vsha256hq_u32(a, b, w), y = vsha256h2q_u32(b, a, w);
    for (int i = 0; i < 16; i++) {
        uint32x4_t n = vsha256su1q_u32(vsha256su0q_u32(w, x), y, w);
        uint32x4_t x2 = vsha256hq_u32(x, y, n);
        y = vsha256h2q_u32(y, x, n);
        x = x2;
        w = n;
    }
    show("sha256", vreinterpretq_u8_u32(veorq_u32(x, y)));
    uint32_t e = vsha1h_u32(vgetq_lane_u32(a, 0));
    x = vsha1cq_u32(a, e, w);
    x = vsha1pq_u32(x, e + 1, w);
    x = vsha1mq_u32(x, e + 2, w);
    x = vsha1su1q_u32(vsha1su0q_u32(x, a, b), w);
    show("sha1", vreinterpretq_u8_u32(x));

    uint32_t c = 0xffffffff, d = 0xffffffff;
    for (int i = 0; i < 100; i++) {
        c = __crc32b(c, (uint8_t)i); c = __crc32h(c, (uint16_t)(i * 77)); c = __crc32w(c, i * 12345u); c = __crc32d(c, i * 0x123456789abcull);
        d = __crc32cb(d, (uint8_t)i); d = __crc32cw(d, i * 54321u); d = __crc32cd(d, ~(uint64_t)i);
    }
    printf("crc %08x %08x\n", c, d);
    show("clmul", vreinterpretq_u8_p128(vmull_p64(0x123456789abcdefull, 0xfedcba9876543210ull)));
    return 0;
}
