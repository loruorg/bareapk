// Single instructions of 32-bit Arm with random operands. Each line has a group of instructions and a hash of all results.
// With the name of a group as the argument, it prints every instruction with its results.
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>

struct state {
    uint32_t r[13], flags, fpscr, code;
    uint64_t d[32];
};

// Loads all registers from the state, runs the code, and stores them again.
__attribute__((naked, noinline, target("arm"))) static void run(struct state *s) {
    __asm__(
        "push {r0, r4-r12, lr}\n"
        "add r1, r0, #64\n"
        "vldmia r1!, {d0-d15}\n"
        "vldmia r1, {d16-d31}\n"
        "ldr r1, [r0, #56]\n"
        "vmsr fpscr, r1\n"
        "ldr r1, [r0, #52]\n"
        "msr apsr_nzcvqg, r1\n"
        "ldr lr, [r0, #60]\n"
        "ldmia r0, {r0-r12}\n"
        "bx lr\n"
        ".globl after\n"
        "after:\n"
        "push {r0}\n"
        "ldr r0, [sp, #4]\n"
        "str r1, [r0, #4]\n"
        "pop {r1}\n"
        "str r1, [r0]\n"
        "add r1, r0, #8\n"
        "stmia r1, {r2-r12}\n"
        "mrs r1, apsr\n"
        "str r1, [r0, #52]\n"
        "vmrs r1, fpscr\n"
        "str r1, [r0, #56]\n"
        "add r1, r0, #64\n"
        "vstmia r1!, {d0-d15}\n"
        "vstmia r1, {d16-d31}\n"
        "pop {r0, r4-r12, pc}\n");
}
extern char after[];

static uint64_t seed = 88172645463325252ull;
static uint32_t next(void) {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    return (uint32_t)(seed >> 16);
}

// Numbers at the borders come more often than others.
static uint32_t number(void) {
    static const uint32_t special[] = {0, 1, 2, 31, 32, 33, 0x7f, 0x80, 0xff, 0x7fff, 0x8000, 0xffff, 0x7fffffff, 0x80000000, 0xffffffff, 0x00ff00ff};
    uint32_t n = next();
    return n & 3 ? next() : special[n >> 8 & 15];
}

// A `float` that is neither very large nor very small.
static uint32_t small_float(void) {
    uint32_t n = next();
    return (n & 0x807fffff) | (0x70 + (n >> 23 & 31)) << 23;
}

enum { PLAIN, FLOATS, DOUBLES, LANES, MEMORY, NEON_MEMORY };

struct group {
    const char *name;
    uint32_t mask, value;
    int kind;
    // Places of register numbers that must stay below 13.
    signed char fields[5];
    int (*good)(uint32_t);
};

static uint32_t bits(uint32_t w, int hi, int lo) { return w >> lo & ((2u << (hi - lo)) - 1); }

// Registers that an operation does not have must have the number 0.
static int good_data(uint32_t w) {
    uint32_t op = bits(w, 24, 21);
    if (op >= 8 && op < 12) return bits(w, 20, 20) && bits(w, 15, 12) == 0;
    return (op != 13 && op != 15) || bits(w, 19, 16) == 0;
}
static int good_mul(uint32_t w) {
    uint32_t op = bits(w, 23, 21);
    if (op == 0) return bits(w, 15, 12) == 0;
    if (op == 5 || op == 7) return bits(w, 19, 16) != bits(w, 15, 12);
    if (op >= 4 || op == 2) return bits(w, 19, 16) != bits(w, 15, 12) && (op != 2 || !bits(w, 20, 20));
    return op != 3 || !bits(w, 20, 20);
}
static int good_half(uint32_t w) {
    uint32_t op = bits(w, 22, 21);
    if (op == 3 || (op == 1 && bits(w, 5, 5))) return bits(w, 15, 12) == 0;
    return op != 2 || bits(w, 19, 16) != bits(w, 15, 12);
}
static int good_parallel(uint32_t w) {
    uint32_t a = bits(w, 22, 20), b = bits(w, 7, 5);
    return a != 0 && a != 4 && b != 5 && b != 6 && bits(w, 11, 8) == 15;
}
static int good_extend(uint32_t w) { return bits(w, 21, 20) != 1 && bits(w, 9, 8) == 0; }
static int good_dual(uint32_t w) {
    uint32_t a = bits(w, 22, 20), b = bits(w, 7, 5);
    if (a == 0) return b < 4;
    if (a == 4) return b < 4 && bits(w, 19, 16) != bits(w, 15, 12);
    return a == 5 && (b < 2 || b > 5);
}
static int good_field(uint32_t w) { return bits(w, 11, 7) + bits(w, 20, 16) < 32; }
static int good_insert(uint32_t w) { return bits(w, 20, 16) >= bits(w, 11, 7); }
// Two registers of 128 bits have even numbers.
static int even(uint32_t w, int lo) { return !bits(w, lo, lo); }
static int good_same(uint32_t w) {
    uint32_t op = bits(w, 11, 8) << 1 | bits(w, 4, 4), size = bits(w, 21, 20), u = bits(w, 24, 24);
    if (op >= 24) return 0;
    if (bits(w, 6, 6) && !(even(w, 0) && even(w, 12) && even(w, 16))) return 0;
    if (op == 3) return 1;
    if (op == 1 || op == 5 || (op >= 8 && op <= 11) || op == 16) return 1;
    if (op == 19 && u) return size == 0;
    if (op == 22) return size == 1 || size == 2;
    if ((op == 20 || op == 21 || op == 23) && bits(w, 6, 6)) return 0;
    if (op == 23 && u) return 0;
    return size != 3;
}
static int good_same_float(uint32_t w) {
    uint32_t op = bits(w, 11, 8) << 1 | bits(w, 4, 4), u = bits(w, 24, 24), high = bits(w, 21, 21);
    if (op < 24 || bits(w, 20, 20) || (bits(w, 6, 6) && !(even(w, 0) && even(w, 12) && even(w, 16)))) return 0;
    switch (op) {
        case 24: return 0;
        case 25: return !u;
        case 26: return !(u && !high && bits(w, 6, 6));
        case 27: return !u || !high;
        case 28: return u || !high;
        case 29: return u;
        case 30: return !u || !bits(w, 6, 6);
        default: return !u;
    }
}
static int good_shift(uint32_t w) {
    uint32_t op = bits(w, 11, 8), u = bits(w, 24, 24), l = bits(w, 7, 7), imm = bits(w, 21, 16);
    if (!l && imm < 8) return 0;
    if (op < 8) return !(op == 4 && !u) && !(op == 6 && !u) && (!bits(w, 6, 6) || (even(w, 0) && even(w, 12)));
    if (op == 8 || op == 9) return !l && even(w, 0);
    if (op == 10) return !l && !bits(w, 6, 6) && even(w, 12);
    return 0;
}
static int good_long(uint32_t w) {
    uint32_t op = bits(w, 11, 8), size = bits(w, 21, 20), u = bits(w, 24, 24);
    if (size == 3 || op == 15) return 0;
    if (op == 4 || op == 6) return even(w, 0) && even(w, 16);
    if (!even(w, 12)) return 0;
    if (op == 1 || op == 3) return even(w, 16);
    if (op == 9 || op == 11 || op == 13) return !u && size != 0;
    if (op == 14) return !u && size == 0;
    return 1;
}
static int good_lane(uint32_t w) {
    uint32_t op = bits(w, 11, 8), size = bits(w, 21, 20), u = bits(w, 24, 24);
    if (size == 0 || size == 3) return 0;
    if (op == 1 || op == 5 || op == 9 || op >= 14) return 0;
    if (op == 0 || op == 4 || op == 8 || op == 12 || op == 13) return !u || (even(w, 12) && even(w, 16));
    return even(w, 12) && (!(op & 1) || !u);
}
static int good_misc(uint32_t w) {
    uint32_t a = bits(w, 17, 16), op = bits(w, 10, 7), size = bits(w, 19, 18), q = bits(w, 6, 6);
    int same = !q || (even(w, 0) && even(w, 12));
    if (a == 0) {
        if (op < 3) return same && op + size < 3;
        if (op == 3 || op == 6 || op == 7) return 0;
        if (op == 10 || op == 11) return same && size == 0;
        return same && size != 3;
    }
    if (a == 1) return same && op < 8 && op != 5 && size != 3;
    if (a == 2) {
        if (bits(w, 3, 0) == bits(w, 15, 12) && bits(w, 5, 5) == bits(w, 22, 22)) return 0;
        if (op == 0) return same && size == 0;
        if (op == 1) return same && size != 3;
        if (op == 2 || op == 3) return same && size != 3 && (q || size != 2);
        if (op == 4 || op == 5) return even(w, 0) && size != 3;
        return op == 6 && !q && even(w, 12) && size != 3;
    }
    return size == 2 && same && op == 8;
}
static int good_misc_float(uint32_t w) {
    uint32_t a = bits(w, 17, 16), op = bits(w, 10, 7), size = bits(w, 19, 18);
    if (size != 2 || (bits(w, 6, 6) && !(even(w, 0) && even(w, 12)))) return 0;
    return a == 1 ? op >= 8 && op != 13 : a == 3 && op >= 12;
}
static int good_constant(uint32_t w) {
    if (bits(w, 5, 5) && bits(w, 11, 8) == 15) return 0;
    return !bits(w, 6, 6) || even(w, 12);
}
static int good_ext(uint32_t w) {
    return bits(w, 6, 6) ? even(w, 0) && even(w, 12) && even(w, 16) : bits(w, 11, 11) == 0;
}
static int good_table(uint32_t w) { return (bits(w, 7, 7) << 4 | bits(w, 19, 16)) + bits(w, 9, 8) < 32; }
static int good_dup(uint32_t w) { return bits(w, 18, 16) != 0 && (!bits(w, 6, 6) || even(w, 12)); }
static int good_vfp(uint32_t w) {
    uint32_t op = bits(w, 23, 23) << 2 | bits(w, 21, 20), other = bits(w, 19, 16);
    if (op == 4) return !bits(w, 6, 6);
    if (op != 7) return 1;
    if (!bits(w, 6, 6)) return bits(w, 7, 7) == 0 && bits(w, 5, 5) == 0;
    if (other == 2 || other == 3) return !bits(w, 8, 8);
    if (other == 5) return bits(w, 5, 5) == 0 && bits(w, 3, 0) == 0;
    if (other == 6 || other == 9) return 0;
    if (other == 7) return bits(w, 7, 7);
    if (other == 10 || other == 11 || other >= 14) return bits(w, 7, 7);
    return 1;
}
static int good_move(uint32_t w) {
    uint32_t v = bits(w, 22, 21) << 2 | bits(w, 6, 5);
    if (!bits(w, 8, 8)) return bits(w, 23, 21) == 0 && bits(w, 6, 5) == 0;
    if (bits(w, 23, 23) && !bits(w, 20, 20))
        return bits(w, 6, 6) == 0 && !(bits(w, 22, 22) && bits(w, 5, 5)) && (!bits(w, 21, 21) || even(w, 16));
    return v != 2 && v != 6 && !(bits(w, 23, 23) && (v == 0 || v == 4));
}
static int good_word_index(uint32_t w) { return bits(w, 6, 5) == 0 && bits(w, 11, 7) < 3; }
static int good_extra(uint32_t w) {
    // Pairs of words need an address that is a multiple of 4.
    if (!bits(w, 20, 20) && bits(w, 6, 5) > 1 && bits(w, 22, 22) && bits(w, 1, 0)) return 0;
    // The address itself is not the same in each run, so nobody stores it.
    if (bits(w, 15, 12) + 1 == bits(w, 19, 16)) return 0;
    return bits(w, 6, 5) != 0 && !(bits(w, 20, 20) == 0 && bits(w, 6, 5) > 1 && (bits(w, 12, 12) || bits(w, 15, 12) == 12)) &&
           (bits(w, 22, 22) ? bits(w, 11, 8) < 2 : bits(w, 11, 8) == 0);
}
static int good_many(uint32_t w) {
    uint32_t n = bits(w, 19, 16);
    return bits(w, 12, 0) && !bits(w, 15, 13) && !bits(w, 22, 22) && !(w >> n & 1);
}
static int good_structure(uint32_t w) {
    uint32_t type = bits(w, 11, 8), size = bits(w, 7, 6), d = bits(w, 22, 22) << 4 | bits(w, 15, 12);
    static const signed char last[16] = {3, 6, 3, 3, 2, 4, 2, 0, 1, 2, 1, -1, -1, -1, -1, -1};
    if (last[type] < 0 || d + last[type] > 31 || bits(w, 5, 4)) return 0;
    if (type == 0 || type == 1 || type == 3 || type == 4 || type == 5 || type == 8 || type == 9) return size != 3;
    return 1;
}
static int good_one_lane(uint32_t w) {
    uint32_t n = bits(w, 9, 8), size = bits(w, 11, 10), a = bits(w, 7, 4), d = bits(w, 22, 22) << 4 | bits(w, 15, 12);
    int step = 1;
    if (size == 3) {
        if (!bits(w, 21, 21) || bits(w, 4, 4) || bits(w, 7, 6) == 3) return 0;
        step = 1 + bits(w, 5, 5);
        return n == 0 ? d + step - 1 < 32 : d + n * step < 32;
    }
    if (size == 0 && a & 1) return 0;
    if (size == 1 && (a & 1 || (n == 0 && a & 2))) return 0;
    if (size == 2 && (a & 3 || (n == 0 && a & 4))) return 0;
    if (size == 1) step = 1 + (a >> 1 & 1);
    if (size == 2) step = 1 + (a >> 2 & 1);
    return d + n * step < 32;
}
static int good_vector_memory(uint32_t w) {
    uint32_t p = bits(w, 24, 24), u = bits(w, 23, 23), back = bits(w, 21, 21), wide = bits(w, 8, 8), n = bits(w, 7, 0);
    uint32_t d = wide ? bits(w, 22, 22) << 4 | bits(w, 15, 12) : bits(w, 15, 12) << 1 | bits(w, 22, 22);
    if (n > 24) return 0;
    if (p && !back) return 1;
    if (p == u && back) return 0;
    if (!p && !u) return 0;
    return n > 0 && (wide ? !(n & 1) && d + n / 2 <= 32 : d + n <= 32);
}
// T32.
static int good_t_data(uint32_t w) {
    uint32_t op = bits(w, 24, 21), rd = bits(w, 11, 8), s = bits(w, 20, 20);
    if (op == 5 || op == 6 || op == 7 || op == 9 || op == 12 || op == 15) return 0;
    if (rd > 12 && !(rd == 15 && s && (op == 0 || op == 4 || op == 8 || op == 13))) return 0;
    return 1;
}
static int good_t_short(uint32_t w) {
    if (bits(w, 15, 10) == 0x11) return bits(w, 9, 8) != 3 && bits(w, 6, 3) < 13 && (bits(w, 7, 7) << 3 | bits(w, 2, 0)) < 13 && (bits(w, 9, 8) != 1 || bits(w, 7, 6));
    return bits(w, 15, 14) == 0;
}
static int good_t_multiply(uint32_t w) {
    uint32_t op = bits(w, 22, 20), op2 = bits(w, 7, 4);
    if (op == 0) return op2 < 2;
    if (op == 1) return op2 < 4;
    if (op == 7) return op2 == 0;
    return op2 < 2;
}
static int good_t_long(uint32_t w) {
    uint32_t op = bits(w, 22, 20), op2 = bits(w, 7, 4);
    if (bits(w, 15, 12) == bits(w, 11, 8)) return 0;
    if (op == 0 || op == 2) return op2 == 0;
    if (op == 4) return op2 == 0 || (op2 >= 8 && op2 < 14);
    if (op == 5) return op2 == 12 || op2 == 13;
    return op == 6 && (op2 == 0 || op2 == 6);
}
static int good_t_register(uint32_t w) {
    uint32_t a = bits(w, 23, 20), b = bits(w, 7, 4);
    if (bits(w, 15, 12) != 15) return 0;
    if (a < 8) return b == 0 || (a < 6 && b >= 8 && b < 12);
    if (b < 8) return b != 3 && b != 7 && a != 11 && a != 15;
    if (a == 8 || a == 9) return b < 12 && (a == 8 || bits(w, 19, 16) == bits(w, 3, 0));
    return b == 8 && (a == 10 || (a == 11 && bits(w, 19, 16) == bits(w, 3, 0)));
}
static int good_t_binary(uint32_t w) {
    uint32_t op = bits(w, 24, 20), lsb = bits(w, 14, 12) << 2 | bits(w, 7, 6), last = bits(w, 4, 0);
    if (bits(w, 26, 26) && op >= 16) return 0;
    if (op == 0 || op == 10 || op == 4 || op == 12) return 1;
    if (bits(w, 5, 5)) return 0;
    if (op == 16 || op == 18 || op == 24 || op == 26) return !((op & 2) && lsb == 0 && last > 15);
    if (op == 20 || op == 28) return lsb + last < 32;
    return op == 22 && last >= lsb;
}

#define NONE {-1, -1, -1, -1, -1}
static const struct group groups[] = {
    {"a32 constant", 0x0e000000, 0x02000000, PLAIN, {12, 16, -1, -1, -1}, good_data},
    {"a32 register", 0x0e000010, 0x00000000, PLAIN, {0, 12, 16, -1, -1}, good_data},
    {"a32 shifted", 0x0e000090, 0x00000010, PLAIN, {0, 8, 12, 16, -1}, good_data},
    {"a32 product", 0x0f0000f0, 0x00000090, PLAIN, {0, 8, 12, 16, -1}, good_mul},
    {"a32 halves", 0x0f900090, 0x01000080, PLAIN, {0, 8, 12, 16, -1}, good_half},
    {"a32 saturated sum", 0x0f900ff0, 0x01000050, PLAIN, {0, 12, 16, -1, -1}, NULL},
    {"a32 clz", 0x0fff0ff0, 0x016f0f10, PLAIN, {0, 12, -1, -1, -1}, NULL},
    {"a32 movw", 0x0fb00000, 0x03000000, PLAIN, {12, -1, -1, -1, -1}, NULL},
    {"a32 parallel", 0x0f800010, 0x06000010, PLAIN, {0, 12, 16, -1, -1}, good_parallel},
    {"a32 pack", 0x0ff00030, 0x06800010, PLAIN, {0, 12, 16, -1, -1}, NULL},
    {"a32 select", 0x0ff00ff0, 0x06800fb0, PLAIN, {0, 12, 16, -1, -1}, NULL},
    {"a32 saturate", 0x0fa00030, 0x06a00010, PLAIN, {0, 12, -1, -1, -1}, NULL},
    {"a32 saturate two", 0x0fb00ff0, 0x06a00f30, PLAIN, {0, 12, -1, -1, -1}, NULL},
    {"a32 extend", 0x0f8000f0, 0x06800070, PLAIN, {0, 12, 16, -1, -1}, good_extend},
    {"a32 reverse", 0x0fbf0f70, 0x06bf0f30, PLAIN, {0, 12, -1, -1, -1}, NULL},
    {"a32 dual", 0x0f800010, 0x07000010, PLAIN, {0, 8, 12, 16, -1}, good_dual},
    {"a32 divide", 0x0fd0f0f0, 0x0710f010, PLAIN, {0, 8, 16, -1, -1}, NULL},
    {"a32 differences", 0x0ff000f0, 0x07800010, PLAIN, {0, 8, 12, 16, -1}, NULL},
    {"a32 field", 0x0fa00070, 0x07a00050, PLAIN, {0, 12, -1, -1, -1}, good_field},
    {"a32 insert", 0x0fe00070, 0x07c00010, PLAIN, {0, 12, -1, -1, -1}, good_insert},
    {"a32 memory", 0x0f000f00, 0x05000000, MEMORY, {12, -1, -1, -1, 16}, NULL},
    {"a32 memory back", 0x0f200f00, 0x04000000, MEMORY, {12, -1, -1, -1, 16}, NULL},
    {"a32 memory index", 0x0f200010, 0x07000000, MEMORY, {12, 0, -1, -1, 16}, good_word_index},
    {"a32 memory extra", 0x0f200090, 0x01000090, MEMORY, {12, 0, -1, -1, 16}, good_extra},
    {"a32 many", 0x0e000000, 0x08000000, MEMORY, {-1, -1, -1, -1, 16}, good_many},
    {"t32 short", 0xffff8000, 0x00000000, PLAIN, NONE, good_t_short},
    {"t32 constant", 0xfa008000, 0xf0000000, PLAIN, {16, -1, -1, -1, -1}, good_t_data},
    {"t32 register", 0xfe008000, 0xea000000, PLAIN, {0, 16, -1, -1, -1}, good_t_data},
    {"t32 binary", 0xfa008000, 0xf2000000, PLAIN, {8, 16, -1, -1, -1}, good_t_binary},
    {"t32 operations", 0xff000000, 0xfa000000, PLAIN, {0, 8, 16, -1, -1}, good_t_register},
    {"t32 multiply", 0xff8000c0, 0xfb000000, PLAIN, {0, 8, 12, 16, -1}, good_t_multiply},
    {"t32 long", 0xff800000, 0xfb800000, PLAIN, {0, 8, 12, 16, -1}, good_t_long},
    {"vfp single", 0x0f000f10, 0x0e000a00, FLOATS, NONE, good_vfp},
    {"vfp double", 0x0f000f10, 0x0e000b00, DOUBLES, NONE, good_vfp},
    {"vfp move", 0x0f000e1f, 0x0e000a10, LANES, {12, -1, -1, -1, -1}, good_move},
    {"vfp memory", 0x0e000e00, 0x0c000a00, NEON_MEMORY, {-1, -1, -1, -1, 16}, good_vector_memory},
    {"neon same", 0xfe800000, 0xf2000000, LANES, NONE, good_same},
    {"neon same float", 0xfe800800, 0xf2000800, FLOATS, NONE, good_same_float},
    {"neon shift", 0xfe800010, 0xf2800010, LANES, NONE, good_shift},
    {"neon constant", 0xfeb80090, 0xf2800010, LANES, NONE, good_constant},
    {"neon long", 0xfe800050, 0xf2800000, LANES, NONE, good_long},
    {"neon lane", 0xfe800050, 0xf2800040, LANES, NONE, good_lane},
    {"neon misc", 0xffb00810, 0xf3b00000, LANES, NONE, good_misc},
    {"neon misc float", 0xffb00810, 0xf3b00000, FLOATS, NONE, good_misc_float},
    {"neon ext", 0xffb00010, 0xf2b00000, LANES, NONE, good_ext},
    {"neon table", 0xffb00c10, 0xf3b00800, LANES, NONE, good_table},
    {"neon dup", 0xffb00f90, 0xf3b00c00, LANES, NONE, good_dup},
    {"neon structures", 0xff900000, 0xf4000000, NEON_MEMORY, {0, -1, -1, -1, 16}, good_structure},
    {"neon one lane", 0xff900000, 0xf4800000, NEON_MEMORY, {0, -1, -1, -1, 16}, good_one_lane},
};

static sigjmp_buf back;
static void illegal(int s) { siglongjmp(back, s); }

static uint8_t memory[1024] __attribute__((aligned(16)));

static uint64_t mix(uint64_t h, const void *p, size_t n) {
    const uint8_t *b = p;
    for (size_t i = 0; i < n; i++) h = (h ^ b[i]) * 0x100000001b3ull;
    return h;
}

int main(int argc, char **argv) {
    uint32_t *code = mmap(NULL, 4096, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (code == MAP_FAILED) return 1;
    signal(SIGILL, illegal);
    signal(SIGSEGV, illegal);
    signal(SIGBUS, illegal);
    int each = argc > 1 && argv[1][0] >= '0' && argv[1][0] <= '9' ? 4000 : 400;
    for (size_t g = 0; g < sizeof groups / sizeof *groups; g++) {
        const struct group *k = &groups[g];
        int thumb = k->name[0] == 't', shown = argc > 1 && strcmp(argv[1], k->name) == 0;
        uint64_t all = 0xcbf29ce484222325ull;
        seed = 88172645463325252ull + g;
        for (int i = 0; i < each; i++) {
            uint32_t w;
            do {
                w = (next() & ~k->mask) | k->value;
                if (!thumb && k->mask >> 28 == 0) w = (w & 0x0fffffff) | (next() & 7 ? 0xe0000000 : (next() % 15) << 28);
                for (int f = 0; f < 5; f++)
                    if (k->fields[f] >= 0 && bits(w, k->fields[f] + 3, k->fields[f]) > 12)
                        w ^= 8u << k->fields[f];
            } while (k->good && !k->good(w));
            struct state s;
            for (int r = 0; r < 13; r++) s.r[r] = number();
            s.flags = next() & 0xf80f0000;
            s.fpscr = 0;
            uint32_t *v = (uint32_t *)s.d;
            for (int r = 0; r < 64; r++) v[r] = number();
            if (k->kind == FLOATS)
                for (int r = 0; r < 64; r++) v[r] = small_float();
            if (k->kind == DOUBLES)
                for (int r = 1; r < 64; r += 2) v[r] = (v[r] & 0x800fffff) | (0x3f0 + (next() & 31)) << 20;
            if (k->kind >= MEMORY) {
                for (size_t b = 0; b < sizeof memory; b++) memory[b] = (uint8_t)next();
                int n = bits(w, 19, 16), index = k->fields[1] >= 0 || k->kind == NEON_MEMORY ? (int)bits(w, 3, 0) : -1;
                if (n == index || bits(w, 15, 12) == (uint32_t)n) {
                    i--;
                    continue;
                }
                if (index >= 0 && index < 13) s.r[index] = next() & 60;
                s.r[n] = (uint32_t)(uintptr_t)memory + 512;
            }
            struct state before = s;
            if (!thumb) {
                code[0] = w;
                code[1] = 0xe51ff004;
                code[2] = (uint32_t)(uintptr_t)after;
            } else {
                uint16_t *h = (uint16_t *)code;
                int n = 0;
                if (k->mask >> 16 != 0xffff) h[n++] = (uint16_t)(w >> 16);
                h[n++] = (uint16_t)w;
                if (n & 1) h[n++] = 0xbf00;
                h[n++] = 0xf8df;
                h[n++] = 0xf000;
                memcpy(h + n, &(uint32_t){(uint32_t)(uintptr_t)after}, 4);
            }
            __builtin___clear_cache((char *)code, (char *)(code + 8));
            s.code = (uint32_t)(uintptr_t)code | (uint32_t)thumb;
            int bad = sigsetjmp(back, 1);
            if (!bad) run(&s);
            // Addresses are not the same in each run.
            if (k->kind >= MEMORY) {
                s.r[bits(w, 19, 16)] -= (uint32_t)(uintptr_t)memory;
                all = mix(all, memory, sizeof memory);
            }
            // The flags of exceptions are cumulative, and vectors have rules of their own for small numbers.
            if (k->name[0] == 'n') s.fpscr &= 0x08000000;
            s.code = bad ? 0xdead : 0;
            all = mix(all, &s, sizeof s);
            if (shown) {
                printf("%08x%s", w, bad ? " bad" : "");
                for (int r = 0; r < 13; r++)
                    if (s.r[r] != before.r[r]) printf(" r%d %x>%x", r, before.r[r], s.r[r]);
                if (s.flags != before.flags) printf(" flags %x>%x", before.flags >> 16, s.flags >> 16);
                if (s.fpscr) printf(" fpscr %x", s.fpscr);
                for (int r = 0; r < 32; r++)
                    if (s.d[r] != before.d[r]) printf(" d%d %016llx>%016llx", r, before.d[r], s.d[r]);
                printf("\n");
            }
        }
        if (argc < 2 || shown || each > 400) printf("%s: %016llx\n", k->name, all);
    }
    return 0;
}
