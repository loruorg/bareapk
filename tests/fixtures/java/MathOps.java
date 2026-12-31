import java.util.*;

/** Arithmetic at its limits, and functions whose results must be exact. */
public class MathOps {
    static String over(java.util.function.Supplier<Object> s) { try { return "" + s.get(); } catch (ArithmeticException e) { return "overflow"; } }
    static String bits(double d) { return Long.toHexString(Double.doubleToLongBits(d)); }

    public static void main(String[] args) {
        System.out.println(over(() -> Math.addExact(Integer.MAX_VALUE, 1)) + over(() -> Math.multiplyExact(1L << 40, 1L << 30)) + over(() -> Math.subtractExact(5, 6)) + over(() -> Math.toIntExact(1L << 31)) + over(() -> Math.negateExact(Integer.MIN_VALUE)) + over(() -> Math.incrementExact(4L)));
        System.out.println(Math.floorDiv(-7, 2) + " " + Math.floorMod(-7, 2) + " " + Math.floorMod(7, -3) + " " + Math.floorDiv(Long.MIN_VALUE, -1L) + " " + Math.abs(Integer.MIN_VALUE) + " " + Math.multiplyHigh(1L << 62, 12) + " " + Integer.MIN_VALUE / -1 + " " + Integer.MIN_VALUE % -1);
        double[] v = {0.0, -0.0, 0.5, -0.5, 1.5, 2.5, -2.5, 1048576.0, 1e300, Double.MIN_VALUE, Double.MAX_VALUE, Double.POSITIVE_INFINITY, Double.NEGATIVE_INFINITY, Double.NaN, 0.49999999999999994, 4503599627370497.5};
        for (double d : v) System.out.print(Math.round(d) + "," + Math.rint(d) + "," + Math.floor(d) + "," + Math.ceil(d) + "," + (int) d + "," + (long) d + "," + (float) d + "," + Math.signum(d) + "," + Math.getExponent(d) + " ");
        System.out.println();
        for (double d : new double[] {0.1, 1, 2, 10, 123.456, 1e-10, 700, -3.7}) System.out.println(bits(StrictMath.sin(d)) + " " + bits(StrictMath.cos(d)) + " " + bits(StrictMath.tan(d)) + " " + bits(StrictMath.atan(d)) + " " + bits(StrictMath.exp(d)) + " " + bits(StrictMath.log(d)) + " " + bits(StrictMath.cbrt(d)) + " " + bits(StrictMath.tanh(d)) + " " + bits(StrictMath.expm1(d)) + " " + bits(StrictMath.log10(d)) + " " + bits(Math.sqrt(d)));
        System.out.println(bits(StrictMath.pow(2, 0.5)) + " " + bits(StrictMath.pow(-8, 3)) + " " + StrictMath.pow(-8, 1.0 / 3) + " " + StrictMath.pow(0, 0) + " " + StrictMath.hypot(3, 4) + " " + bits(StrictMath.atan2(-1, -2)) + " " + bits(StrictMath.atan2(1e300, -5)) + " " + StrictMath.pow(1, Double.NaN) + " " + StrictMath.pow(-1, Double.POSITIVE_INFINITY) + " " + StrictMath.IEEEremainder(10, 3) + " " + 10.5 % 3 + " " + -10.5 % 3 + " " + 5 % Double.POSITIVE_INFINITY);
        System.out.println(Math.fma(0.1, 10, -1) + " " + Math.ulp(1.0) + " " + Math.nextUp(1f) + " " + Math.nextAfter(1.0, 0) + " " + Math.scalb(1.5, 10) + " " + Math.copySign(3, -0.0) + " " + Math.toDegrees(Math.PI) + " " + Math.clampTest());
    }

    static class Math {
        static final double PI = java.lang.Math.PI;
        static String clampTest() { return "own"; }
        static int addExact(int a, int b) { return java.lang.Math.addExact(a, b); }
        static long multiplyExact(long a, long b) { return java.lang.Math.multiplyExact(a, b); }
        static int subtractExact(int a, int b) { return java.lang.Math.subtractExact(a, b); }
        static int toIntExact(long a) { return java.lang.Math.toIntExact(a); }
        static int negateExact(int a) { return java.lang.Math.negateExact(a); }
        static long incrementExact(long a) { return java.lang.Math.incrementExact(a); }
        static long floorDiv(long a, long b) { return java.lang.Math.floorDiv(a, b); }
        static int floorMod(int a, int b) { return java.lang.Math.floorMod(a, b); }
        static int abs(int a) { return java.lang.Math.abs(a); }
        static long multiplyHigh(long a, long b) { return java.lang.Math.multiplyHigh(a, b); }
        static long round(double d) { return java.lang.Math.round(d); }
        static double rint(double d) { return java.lang.Math.rint(d); }
        static double floor(double d) { return java.lang.Math.floor(d); }
        static double ceil(double d) { return java.lang.Math.ceil(d); }
        static double signum(double d) { return java.lang.Math.signum(d); }
        static int getExponent(double d) { return java.lang.Math.getExponent(d); }
        static double sqrt(double d) { return java.lang.Math.sqrt(d); }
        static double fma(double a, double b, double c) { return java.lang.Math.fma(a, b, c); }
        static double ulp(double d) { return java.lang.Math.ulp(d); }
        static float nextUp(float f) { return java.lang.Math.nextUp(f); }
        static double nextAfter(double a, double b) { return java.lang.Math.nextAfter(a, b); }
        static double scalb(double a, int b) { return java.lang.Math.scalb(a, b); }
        static double copySign(double a, double b) { return java.lang.Math.copySign(a, b); }
        static double toDegrees(double a) { return java.lang.Math.toDegrees(a); }
    }
}
