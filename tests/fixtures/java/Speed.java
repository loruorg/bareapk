import java.util.*;

/**
 * Small programs that keep a processor busy. Without arguments each runs once with little work and prints its result. With
 * `time` as the argument each runs with more work, and its best time of five is printed. A second argument picks one program,
 * and a third one runs it that many times.
 */
public class Speed {
    interface Work { long run(int size); }

    static long sieve(int n) { boolean[] c = new boolean[n + 1]; int count = 0; for (int i = 2; i <= n; i++) { if (c[i]) continue; count++; for (long j = (long) i * i; j <= n; j += i) c[(int) j] = true; } return count; }

    static long fannkuch(int n) {
        int[] p = new int[n], q = new int[n], s = new int[n];
        int sign = 1, max = 0, sum = 0;
        for (int i = 0; i < n; i++) p[i] = q[i] = s[i] = i;
        while (true) {
            int q0 = p[0];
            if (q0 != 0) {
                for (int i = 1; i < n; i++) q[i] = p[i];
                int flips = 1;
                while (true) {
                    int qq = q[q0];
                    if (qq == 0) { sum += sign * flips; if (flips > max) max = flips; break; }
                    q[q0] = q0;
                    if (q0 >= 3) { int i = 1, j = q0 - 1; do { int t = q[i]; q[i] = q[j]; q[j] = t; i++; j--; } while (i < j); }
                    q0 = qq;
                    flips++;
                }
            }
            if (sign == 1) { int t = p[0]; p[0] = p[1]; p[1] = t; sign = -1; continue; }
            int t = p[1]; p[1] = p[2]; p[2] = t; sign = 1;
            for (int i = 2; i < n; i++) {
                int sx = s[i];
                if (sx != 0) { s[i] = sx - 1; break; }
                if (i == n - 1) return (long) sum << 8 | max;
                s[i] = i;
                t = p[0]; for (int j = 0; j <= i; j++) p[j] = p[j + 1]; p[i + 1] = t;
            }
        }
    }

    static class Tree { Tree l, r; Tree(int d) { if (d > 0) { l = new Tree(d - 1); r = new Tree(d - 1); } } int count() { return l == null ? 1 : 1 + l.count() + r.count(); } }
    static long trees(int depth) { long sum = 0; Tree keep = new Tree(depth); for (int d = 4; d <= depth; d += 4) for (int i = 1 << depth - d; i > 0; i--) sum += new Tree(d).count(); return sum + keep.count(); }

    static long strings(int n) { long h = 0; for (int i = 0; i < n; i++) { StringBuilder b = new StringBuilder(); b.append("item ").append(i).append(':').append(i * 0.5f > 10).append(' ').append((char) ('a' + i % 26)); String s = b.toString(); h = h * 31 + s.hashCode() + s.indexOf(':') + s.substring(3).length(); } return h; }

    static long maps(int n) { HashMap<Integer, Integer> m = new HashMap<>(); long h = 0; for (int i = 0; i < n; i++) m.merge(i * 7919 % 50021, i, Integer::sum); for (int i = 0; i < n; i++) { Integer v = m.get(i); if (v != null) h += v; } for (Map.Entry<Integer, Integer> e : m.entrySet()) h ^= (long) e.getKey() * e.getValue(); return h; }

    static int fib(int n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }

    static long bodies(int steps) { double[] x = {0, 4.84, 8.34, 12.89}, y = {0, -1.16, 4.12, -15.11}, vx = {0, 0.6, -1.01, 1.08}, vy = {0, 2.81, 1.82, 0.86}, m = {39.47, 0.037, 0.011, 0.0017}; for (int s = 0; s < steps; s++) { for (int i = 0; i < 4; i++) for (int j = i + 1; j < 4; j++) { double dx = x[i] - x[j], dy = y[i] - y[j], d = dx * dx + dy * dy, f = 0.001 / (d * Math.sqrt(d)); vx[i] -= dx * m[j] * f; vy[i] -= dy * m[j] * f; vx[j] += dx * m[i] * f; vy[j] += dy * m[i] * f; } for (int i = 0; i < 4; i++) { x[i] += 0.001 * vx[i]; y[i] += 0.001 * vy[i]; } } return Double.doubleToLongBits(x[1] + y[3]); }

    interface Shape { int area(int k); }
    static class Square implements Shape { public int area(int k) { return k * k; } }
    static class Wide implements Shape { int w = 3; public int area(int k) { return w * k; } }
    static class Line implements Shape { public int area(int k) { return 0; } }
    static long calls(int n) { Shape[] s = {new Square(), new Wide(), new Line(), new Wide()}; long sum = 0; for (int i = 0; i < n; i++) sum += s[i & 3].area(i); return sum; }

    static long matrix(int n) { long[][] a = new long[n][n], b = new long[n][n], c = new long[n][n]; for (int i = 0; i < n; i++) for (int j = 0; j < n; j++) { a[i][j] = i ^ j; b[i][j] = i + j; } for (int i = 0; i < n; i++) for (int j = 0; j < n; j++) { long s = 0; for (int k = 0; k < n; k++) s += a[i][k] * b[k][j]; c[i][j] = s; } long h = 0; for (long[] r : c) for (long v : r) h = h * 31 + v; return h; }

    static long sort(int n) { Integer[] a = new Integer[n]; long seed = 1; for (int i = 0; i < n; i++) { seed = seed * 6364136223846793005L + 1; a[i] = (int) (seed >>> 40); } Arrays.sort(a, (x, y) -> Integer.compare(y, x)); return (long) a[0] << 32 | a[n - 1]; }

    public static void main(String[] args) {
        String[] names = {"sieve", "fannkuch", "binary trees", "strings", "HashMap", "fib", "n-body", "interface calls", "matrix", "sort"};
        Work[] work = {Speed::sieve, Speed::fannkuch, Speed::trees, Speed::strings, Speed::maps, Speed::fib, Speed::bodies, Speed::calls, Speed::matrix, Speed::sort};
        int[] small = {10_000, 6, 8, 1000, 10_000, 15, 1000, 10_000, 20, 1000}, large = {2_000_000, 8, 16, 60_000, 200_000, 27, 100_000, 3_000_000, 120, 30_000};
        int rounds = args.length > 2 ? Integer.parseInt(args[2]) : 5;
        for (int i = 0; i < names.length; i++) {
            if (args.length > 1 && !names[i].equals(args[1])) continue;
            if (args.length == 0) { System.out.println(names[i] + " " + work[i].run(small[i])); continue; }
            long best = Long.MAX_VALUE, result = 0;
            for (int k = 0; k < rounds; k++) { long t = System.nanoTime(); result = work[i].run(large[i]); best = Math.min(best, System.nanoTime() - t); }
            System.out.printf(Locale.ROOT, "%-16s %8.2f ms   %d%n", names[i], best / 1e6, result);
        }
    }
}
