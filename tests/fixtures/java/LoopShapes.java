import java.util.Arrays;

/** Loops of all shapes over arrays, with limits at the edges of numbers and with wrong indexes at the end. */
public class LoopShapes {
    static int[] numbers = new int[0];
    static int calls;

    static long up(int[] a, int from, int to, int step) {
        long sum = 0;
        try {
            for (int i = from; i < to; i += step) {
                sum = sum * 31 + a[i];
            }
        } catch (ArrayIndexOutOfBoundsException e) {
            // The text of the exception is another one on Android.
            sum = sum * 7 + 1;
        }
        return sum;
    }

    static long steps(int[] a, int n) {
        long sum = 0;
        for (int i = 0; i < n; i += 2) sum += a[i];
        for (int i = 1; i < n; i += 3) sum = sum * 3 + a[i];
        for (int i = 0; i < n; i += 7) sum ^= (long) a[i] << (i & 31);
        for (int i = 0; i + 1 < a.length && i < n; i += 2) sum += a[i] * a[i + 1];
        for (int i = 2; i < a.length; i++) sum += a[i - 2] - a[i - 1] * a[i];
        return sum;
    }

    static long down(int[] a) {
        long sum = 0;
        for (int i = a.length - 1; i >= 0; i--) sum = sum * 5 + a[i];
        for (int i = a.length; --i > 0; ) sum += a[i] - a[i - 1];
        for (int i = a.length - 1; i > 0; i -= 3) sum ^= a[i];
        return sum;
    }

    /** The inner and the outer loop have one head. */
    static int marks(int n) {
        boolean[] c = new boolean[n + 1];
        int count = 0;
        for (int i = 2; i <= n; i++) {
            if (c[i]) continue;
            count++;
            for (long j = (long) i * i; j <= n; j += i) c[(int) j] = true;
        }
        return count;
    }

    static int runs(byte[] a) {
        int i = 0;
        int runs = 0;
        while (true) {
            while (i < a.length && a[i] == 0) i++;
            if (i >= a.length) return runs;
            while (i < a.length && a[i] != 0) i++;
            runs++;
        }
    }

    /** The limit and the array change while the loop runs. */
    static long moving(int[] a, int n) {
        long sum = 0;
        for (int i = 0; i < n; i++) {
            sum += a[i];
            if (a[i] % 11 == 3) n--;
            if (a[i] % 13 == 5) a = Arrays.copyOf(a, a.length);
            if (i % 5 == 4) i++;
        }
        return sum;
    }

    /** The array of a field can become another one, and a call can do that. */
    static long fields() {
        long sum = 0;
        for (int i = 0; i < numbers.length; i++) {
            sum = sum * 3 + numbers[i];
            if (sum % 17 == 4) shorter();
        }
        return sum;
    }

    static void shorter() {
        calls++;
        numbers = Arrays.copyOf(numbers, numbers.length - 1);
    }

    static long twice(long[][] a, long[][] b, int n) {
        long all = 0;
        for (int i = 0; i < n; i++) {
            for (int j = 0; j < n; j++) {
                long s = 0;
                for (int k = 0; k < n; k++) s += a[i][k] * b[k][j];
                all = all * 31 + s;
            }
        }
        return all;
    }

    static int copy(byte[] from, char[] to, int at) {
        int n = 0;
        try {
            for (int i = 0; i < from.length; i++) {
                to[at + i] = (char) (from[i] & 0xff);
                n++;
            }
        } catch (ArrayIndexOutOfBoundsException e) {
            return -n;
        }
        return n;
    }

    static int first(double[] a, double limit) {
        for (int i = 0; i < a.length; i++) {
            if (a[i] > limit) return i;
        }
        return -1;
    }

    static int nearTheEnd(int[] a) {
        int rounds = 0;
        for (int i = Integer.MAX_VALUE - 5; i > 0; i += 3) rounds += 1 + (i & 1);
        for (int i = Integer.MIN_VALUE; i < Integer.MIN_VALUE + 10; i += 4) rounds += 100;
        try {
            for (int i = Integer.MAX_VALUE - 2; i < Integer.MAX_VALUE; i++) rounds += a[i];
        } catch (ArrayIndexOutOfBoundsException e) {
            rounds += 10_000;
        }
        return rounds;
    }

    public static void main(String[] args) {
        long[] sums = new long[12];
        int[] limits = {Integer.MIN_VALUE, -1, 0, 1, 2, 3, 4, 5, 8, 9, 17, 64, 65, Integer.MAX_VALUE - 1, Integer.MAX_VALUE};
        for (int round = 0; round < 1500; round++) {
            int length = round % 70;
            int[] a = new int[length];
            byte[] b = new byte[length];
            double[] d = new double[length];
            for (int i = 0; i < length; i++) {
                a[i] = i * i * 7919 + round * 31 - 1000;
                b[i] = (byte) (a[i] >> 3 & a[i]);
                d[i] = a[i] / 3.0;
            }
            for (int to : limits) {
                sums[0] = sums[0] * 31 + up(a, round % 5 - 1, to, 1 + round % 4);
            }
            sums[1] = sums[1] * 31 + steps(a, Math.max(0, length - round % 3));
            sums[2] = sums[2] * 31 + down(a);
            sums[3] = sums[3] * 31 + marks(length);
            sums[4] = sums[4] * 31 + runs(b);
            sums[5] = sums[5] * 31 + moving(a, length);
            numbers = a;
            sums[6] = sums[6] * 31 + fields();
            sums[7] = sums[7] * 31 + copy(b, new char[70], round % 9 - 1);
            sums[8] = sums[8] * 31 + first(d, round * 100);
            sums[9] = sums[9] * 31 + nearTheEnd(a);
            if (round % 10 == 0) {
                int n = round % 23;
                long[][] x = new long[n][n];
                long[][] y = new long[n][n];
                for (int i = 0; i < n * n; i++) {
                    x[i / n][i % n] = i ^ round;
                    y[i % n][i / n] = i + round;
                }
                sums[10] = sums[10] * 31 + twice(x, y, n);
            }
            sums[11] = calls;
        }
        for (int i = 0; i < sums.length; i++) {
            System.out.println(i + " " + sums[i]);
        }
    }
}
