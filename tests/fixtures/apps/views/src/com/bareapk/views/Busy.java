package com.bareapk.views;

/** As much code of its own as a larger app has at its start. A file with machine code for the next start pays only then. */
final class Busy {
    private static final int TIMES = 2000;

    private Busy() { }

    private static int m01(int x) { for (int i = 0; i < TIMES; i++) x = x * 31 + i; return x; }
    private static int m02(int x) { for (int i = 0; i < TIMES; i++) x = x * 33 + i; return x; }
    private static int m03(int x) { for (int i = 0; i < TIMES; i++) x = x * 37 + i; return x; }
    private static int m04(int x) { for (int i = 0; i < TIMES; i++) x = x * 41 + i; return x; }
    private static int m05(int x) { for (int i = 0; i < TIMES; i++) x = x * 43 + i; return x; }
    private static int m06(int x) { for (int i = 0; i < TIMES; i++) x = x * 47 + i; return x; }
    private static int m07(int x) { for (int i = 0; i < TIMES; i++) x = x * 53 + i; return x; }
    private static int m08(int x) { for (int i = 0; i < TIMES; i++) x = x * 59 + i; return x; }
    private static int m09(int x) { for (int i = 0; i < TIMES; i++) x = x * 61 + i; return x; }
    private static int m10(int x) { for (int i = 0; i < TIMES; i++) x = x * 67 + i; return x; }
    private static int m11(int x) { for (int i = 0; i < TIMES; i++) x = x * 71 + i; return x; }
    private static int m12(int x) { for (int i = 0; i < TIMES; i++) x = x * 73 + i; return x; }
    private static int m13(int x) { for (int i = 0; i < TIMES; i++) x = x * 79 + i; return x; }
    private static int m14(int x) { for (int i = 0; i < TIMES; i++) x = x * 83 + i; return x; }
    private static int m15(int x) { for (int i = 0; i < TIMES; i++) x = x * 89 + i; return x; }
    private static int m16(int x) { for (int i = 0; i < TIMES; i++) x = x * 97 + i; return x; }
    private static int m17(int x) { for (int i = 0; i < TIMES; i++) x = x * 101 + i; return x; }
    private static int m18(int x) { for (int i = 0; i < TIMES; i++) x = x * 103 + i; return x; }
    private static int m19(int x) { for (int i = 0; i < TIMES; i++) x = x * 107 + i; return x; }
    private static int m20(int x) { for (int i = 0; i < TIMES; i++) x = x * 109 + i; return x; }
    private static int m21(int x) { for (int i = 0; i < TIMES; i++) x = x * 113 + i; return x; }
    private static int m22(int x) { for (int i = 0; i < TIMES; i++) x = x * 127 + i; return x; }
    private static int m23(int x) { for (int i = 0; i < TIMES; i++) x = x * 131 + i; return x; }
    private static int m24(int x) { for (int i = 0; i < TIMES; i++) x = x * 137 + i; return x; }
    private static int m25(int x) { for (int i = 0; i < TIMES; i++) x = x * 139 + i; return x; }
    private static int m26(int x) { for (int i = 0; i < TIMES; i++) x = x * 149 + i; return x; }
    private static int m27(int x) { for (int i = 0; i < TIMES; i++) x = x * 151 + i; return x; }
    private static int m28(int x) { for (int i = 0; i < TIMES; i++) x = x * 157 + i; return x; }
    private static int m29(int x) { for (int i = 0; i < TIMES; i++) x = x * 163 + i; return x; }
    private static int m30(int x) { for (int i = 0; i < TIMES; i++) x = x * 167 + i; return x; }

    static int all(int x) {
        x = m06(m05(m04(m03(m02(m01(x))))));
        x = m12(m11(m10(m09(m08(m07(x))))));
        x = m18(m17(m16(m15(m14(m13(x))))));
        x = m24(m23(m22(m21(m20(m19(x))))));
        x = m30(m29(m28(m27(m26(m25(x))))));
        return x;
    }
}
