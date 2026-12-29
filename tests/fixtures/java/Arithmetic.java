/** Numbers at the edges of their ranges. */
public class Arithmetic {
    static int[] ints = {0, 1, -1, 2, -2, 7, 31, 32, 33, 255, -128, 65535, Integer.MAX_VALUE, Integer.MIN_VALUE};
    static long[] longs = {0, 1, -1, 3, 63, 64, 65, 1L << 32, -(1L << 40), Long.MAX_VALUE, Long.MIN_VALUE};
    static double[] doubles = {0.0, -0.0, 1.5, -2.25, 1e10, -1e300, Double.MIN_VALUE, Double.MAX_VALUE,
        Double.POSITIVE_INFINITY, Double.NEGATIVE_INFINITY, Double.NaN};

    public static void main(String[] args) {
        long h = 17;
        for (int a : ints) {
            for (int b : ints) {
                h = h * 31 + (a + b) + (a - b) * 3 + (a * b) * 5 + (a & b) + (a | b) + (a ^ b);
                h = h * 31 + (a << b) + (a >> b) + (a >>> b);
                if (b != 0) h = h * 31 + a / b + a % b;
                h = h * 31 + (a < b ? 1 : 2) + (a == b ? 3 : 4) + Integer.compare(a, b);
            }
            System.out.println(a + " " + (byte) a + " " + (short) a + " " + (int) (char) a + " " + (-a) + " " + (~a)
                + " " + Float.floatToIntBits((float) a) + " " + (double) a + " " + (long) a + " " + a / 7 + " " + a % 7 + " " + a / 16);
        }
        System.out.println("ints " + h);
        for (long a : longs) {
            for (long b : longs) {
                h = h * 31 + (a + b) + (a - b) * 3 + (a * b) * 5 + (a & b) + (a | b) + (a ^ b);
                h = h * 31 + (a << b) + (a >> b) + (a >>> b) + Long.compare(a, b);
                if (b != 0) h = h * 31 + a / b + a % b;
            }
            System.out.println(a + " " + (int) a + " " + Float.floatToIntBits((float) a) + " " + Double.doubleToLongBits((double) a) + " " + a / 10 + " " + a % 10);
        }
        System.out.println("longs " + h);
        for (double a : doubles) {
            StringBuilder s = new StringBuilder();
            for (double b : doubles) {
                s.append(bits(a + b)).append(' ').append(bits(a * b)).append(' ').append(bits(a / b)).append(' ').append(bits(a % b)).append(' ')
                    .append(a < b).append(a > b).append(a == b).append(a <= b).append(a >= b).append(' ');
                float x = (float) a, y = (float) b;
                s.append(Float.floatToIntBits(x - y)).append(' ').append(Float.floatToIntBits(x % y)).append(' ').append(x < y).append(x >= y).append(';');
            }
            System.out.println(s);
            System.out.println((int) a + " " + (long) a + " " + Float.floatToIntBits((float) a) + " " + (int) (float) a + " " + (long) (float) a
                + " " + (byte) a + " " + (char) (int) a + 0);
        }
        System.out.println(divide(1, 0) + divide(Integer.MIN_VALUE, -1) + remainder(5, 0));
        int i = 5;
        i += 3.7;
        i -= 'a';
        i <<= 33;
        byte b = (byte) 200;
        b >>>= 1;
        short s = (short) 40000;
        s /= 3;
        char c = 'x';
        c += 1;
        System.out.println(i + " " + b + " " + s + " " + c + " " + (c + 1) + " " + (char) (c + 1));
        System.out.println(0x1.8p3 + " " + 1_000_000 + " " + 0b1011 + " " + 017 + " " + 1e-5f + " " + 100.0f + " " + 1.0E7);
        System.out.println(Integer.toBinaryString(-8) + " " + Integer.toHexString(-1) + " " + Long.toOctalString(-1)
            + " " + Integer.toString(-255, 16) + " " + Long.toString(Long.MIN_VALUE, 36) + " " + Integer.parseInt("-7f", 16));
        System.out.println(Integer.bitCount(12345) + " " + Integer.reverse(1) + " " + Integer.highestOneBit(1000) + " "
            + Integer.numberOfLeadingZeros(1) + " " + Integer.numberOfTrailingZeros(64) + " " + Integer.rotateLeft(7, 30)
            + " " + Long.bitCount(-1) + " " + Long.reverseBytes(1) + " " + Long.numberOfLeadingZeros(5));
        System.out.println(Integer.toUnsignedString(-1) + " " + Integer.divideUnsigned(-1, 3) + " "
            + Long.toUnsignedString(-1) + " " + Long.divideUnsigned(-1, 10) + " " + Long.remainderUnsigned(-1, 10));
    }

    static String bits(double d) {
        return Long.toHexString(Double.doubleToLongBits(d));
    }

    static String divide(int a, int b) {
        try {
            return a / b + ";";
        } catch (ArithmeticException e) {
            return e.getClass().getSimpleName() + ";";
        }
    }

    static String remainder(long a, long b) {
        try {
            return a % b + ";";
        } catch (ArithmeticException e) {
            return e.getClass().getSimpleName() + ";";
        }
    }
}
