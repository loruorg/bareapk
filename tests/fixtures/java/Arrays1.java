import java.util.*;
import java.util.stream.*;

/** Arrays of each type and the helpers in `java.util.Arrays`. */
public class Arrays1 {
    public static void main(String[] args) {
        boolean[] z = {true, false}; byte[] b = {1, -2}; short[] s = {3, -4}; char[] c = {'x', '\uffff'}; int[] i = {5, -6}; long[] j = {7L, -8L}; float[] f = {1.5f, -0f}; double[] d = {2.5, Double.NaN}; Object[] o = {"s", null, 1};
        System.out.println(Arrays.toString(z) + Arrays.toString(b) + Arrays.toString(s) + (int) c[1] + Arrays.toString(i) + Arrays.toString(j) + Arrays.toString(f) + Arrays.toString(d) + Arrays.toString(o));
        System.out.println(Arrays.hashCode(z) + " " + Arrays.hashCode(b) + " " + Arrays.hashCode(s) + " " + Arrays.hashCode(c) + " " + Arrays.hashCode(i) + " " + Arrays.hashCode(j) + " " + Arrays.hashCode(f) + " " + Arrays.hashCode(d) + " " + Arrays.hashCode(o));
        System.out.println(z.getClass() + " " + new int[0][0].getClass().getName() + " " + new String[0][][].getClass().getName() + " " + int[].class.getComponentType() + " " + Object[].class.isAssignableFrom(String[].class) + Object[].class.isAssignableFrom(int[].class) + (new int[0][] instanceof Object[]));
        int[][][] deep = new int[2][3][];
        deep[1][2] = new int[] {9};
        int[][] jag = {{1}, {2, 3}, {}};
        System.out.println(Arrays.deepToString(deep) + Arrays.deepToString(jag) + Arrays.deepHashCode(jag) + Arrays.deepEquals(jag, new int[][] {{1}, {2, 3}, {}}) + jag.clone()[1].equals(jag[1]));
        try { new int[-1][].clone(); } catch (NegativeArraySizeException e) { System.out.println("negative"); }
        try { Object[] strings = new String[1]; strings[0] = 5; } catch (ArrayStoreException e) { System.out.println("store"); }
        try { i[2] = 0; } catch (ArrayIndexOutOfBoundsException e) { System.out.println("index"); }
        try { int[] none = null; System.out.println(none.length); } catch (NullPointerException e) { System.out.println("null"); }
        int[] a = IntStream.range(0, 10).toArray();
        System.arraycopy(a, 0, a, 3, 5);
        System.out.println(Arrays.toString(a));
        System.arraycopy(a, 4, a, 1, 5);
        System.out.println(Arrays.toString(a));
        try { System.arraycopy(a, 8, a, 0, 5); } catch (IndexOutOfBoundsException e) { System.out.println("range"); }
        try { System.arraycopy(new Object[] {"a", 1}, 0, new String[2], 0, 2); } catch (ArrayStoreException e) { System.out.println("mixed"); }
        Random r = new Random(5);
        for (int n : new int[] {0, 1, 7, 50, 300, 5000}) {
            int[] x = r.ints(n, -1000, 1000).toArray();
            long[] y = Arrays.stream(x).asLongStream().toArray();
            double[] w = Arrays.stream(x).mapToDouble(v -> v / 7.0).toArray();
            Integer[] q = Arrays.stream(x).boxed().toArray(Integer[]::new);
            int sum = Arrays.stream(x).sum();
            Arrays.sort(x); Arrays.sort(y); Arrays.parallelSort(w); Arrays.sort(q, Comparator.comparing((Integer v) -> v % 10).thenComparing(Comparator.reverseOrder()));
            boolean ok = true;
            for (int k = 1; k < n; k++) ok &= x[k - 1] <= x[k] && y[k - 1] <= y[k] && w[k - 1] <= w[k] && q[k - 1] % 10 <= q[k] % 10;
            System.out.print(ok + " " + (sum == Arrays.stream(q).mapToInt(v -> v).sum()) + " " + (n == 0 ? -1 : Arrays.binarySearch(x, x[n / 2]) >= 0 ? 1 : 0) + "; ");
        }
        System.out.println();
        double[] odd = {3, Double.NaN, -0.0, 0.0, Double.NEGATIVE_INFINITY, 1};
        Arrays.sort(odd);
        System.out.println(Arrays.toString(odd) + Arrays.binarySearch(new char[] {'a', 'c'}, 'b') + Arrays.binarySearch(new String[] {"a", "b", "d"}, "c"));
        int[] fill = new int[6];
        Arrays.fill(fill, 1, 4, 7);
        Arrays.setAll(fill, k -> fill[k] + k);
        Arrays.parallelPrefix(fill, Integer::sum);
        System.out.println(Arrays.toString(fill) + Arrays.toString(Arrays.copyOfRange(fill, 4, 8)) + Arrays.equals(fill, 0, 2, fill, 0, 2) + Arrays.compare(new int[] {1, 2}, new int[] {1, 3}) + Arrays.mismatch(new byte[] {1, 2, 3}, new byte[] {1, 2, 4}));
        List<String> view = Arrays.asList("x", "y");
        view.set(0, "z");
        try { view.add("w"); } catch (UnsupportedOperationException e) { System.out.println(view + "fixed"); }
        char[][] board = new char[3][3];
        for (char[] row : board) Arrays.fill(row, '.');
        board[1][1] = '#';
        System.out.println(Arrays.stream(board).map(String::new).collect(Collectors.joining("/")));
        long[] l = new long[1 << 16];
        for (int k = 0; k < l.length; k++) l[k] = (long) k * k;
        System.out.println(LongStream.of(l).sum() + " " + l[65535]);
    }
}
