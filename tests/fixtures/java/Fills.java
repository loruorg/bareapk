import java.util.Arrays;
import java.util.Random;

/** Filling and comparing arrays of all types, with all lengths and wrong ranges. */
public class Fills {
    static String fails(Runnable r) {
        try {
            r.run();
            return "nothing";
        } catch (RuntimeException e) {
            return e.getClass().getSimpleName() + " " + (e instanceof NullPointerException ? "" : e.getMessage());
        }
    }

    public static void main(String[] args) {
        Random r = new Random(9);
        long all = 0;
        for (int len = 0; len < 80; len++) {
            int from = r.nextInt(len + 1);
            int to = from + r.nextInt(len - from + 1);
            boolean[] z = new boolean[len];
            byte[] b = new byte[len];
            short[] s = new short[len];
            char[] c = new char[len];
            int[] i = new int[len];
            long[] j = new long[len];
            float[] f = new float[len];
            double[] d = new double[len];
            Arrays.fill(z, true);
            Arrays.fill(b, (byte) -3);
            Arrays.fill(s, (short) -300);
            Arrays.fill(c, 'é');
            Arrays.fill(i, -70_000);
            Arrays.fill(j, 1L << 40);
            Arrays.fill(f, -0.5f);
            Arrays.fill(d, Double.NaN);
            Arrays.fill(z, from, to, false);
            Arrays.fill(b, from, to, (byte) 100);
            Arrays.fill(s, from, to, (short) 9);
            Arrays.fill(c, from, to, 'x');
            Arrays.fill(i, from, to, 5);
            Arrays.fill(j, from, to, -5);
            Arrays.fill(f, from, to, Float.MIN_VALUE);
            Arrays.fill(d, from, to, -0.0);
            all = all * 31 + Arrays.hashCode(z) + Arrays.hashCode(b) + Arrays.hashCode(s) + Arrays.hashCode(c);
            all = all * 31 + Arrays.hashCode(i) + Arrays.hashCode(j) + Arrays.hashCode(f) + Arrays.hashCode(d);
            for (int at = 0; at <= len; at++) {
                byte[] b2 = b.clone();
                short[] s2 = s.clone();
                char[] c2 = c.clone();
                int[] i2 = i.clone();
                long[] j2 = j.clone();
                double[] d2 = d.clone();
                if (at < len) {
                    b2[at]++;
                    s2[at]--;
                    c2[at]++;
                    i2[at] ^= 1 << 31;
                    j2[at] ^= 1L << 63;
                    d2[at] = 7;
                }
                all = all * 7 + Arrays.mismatch(b, b2) + Arrays.mismatch(s, s2) + Arrays.mismatch(c, c2);
                all = all * 7 + Arrays.mismatch(i, i2) + Arrays.mismatch(j, j2) + Arrays.mismatch(d, d2);
                all = all * 7 + (Arrays.equals(b, b2) ? 1 : 0) + (Arrays.equals(d, d2) ? 2 : 0);
                all = all * 7 + Arrays.compare(b, b2) + Arrays.compare(j, j2);
                all = all * 7 + Arrays.mismatch(b, from, len, b2, from, len) + Arrays.mismatch(s, from, to, s2, 0, at);
            }
        }
        System.out.println(all);
        int[] a = new int[4];
        System.out.println(fails(() -> Arrays.fill(a, 3, 2, 1)));
        System.out.println(fails(() -> Arrays.fill(a, -1, 2, 1)));
        System.out.println(fails(() -> Arrays.fill(a, 1, 5, 1)));
        System.out.println(fails(() -> Arrays.fill((int[]) null, 1)));
        System.out.println(fails(() -> Arrays.fill((long[]) null, 0, 1, 1)));
        System.out.println(Arrays.toString(a));
    }
}
