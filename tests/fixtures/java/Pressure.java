import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.*;

/** Many threads that make garbage and check that nothing they keep changes. */
public class Pressure {
    static class Tree { Tree left, right; final long tag; final int[] load; Tree(int depth, long seed) { tag = seed; load = new int[(int) (seed & 15)]; Arrays.fill(load, (int) seed); if (depth > 0) { left = new Tree(depth - 1, seed * 31 + 1); right = new Tree(depth - 1, seed * 31 + 2); } } long check(long seed) { if (tag != seed || load.length != (seed & 15)) throw new IllegalStateException("tag"); for (int v : load) if (v != (int) seed) throw new IllegalStateException("load"); return 1 + (left == null ? 0 : left.check(seed * 31 + 1) + right.check(seed * 31 + 2)); } }

    public static void main(String[] args) throws Exception {
        int threads = 8;
        AtomicLong nodes = new AtomicLong(), strings = new AtomicLong();
        ConcurrentHashMap<Integer, String> shared = new ConcurrentHashMap<>();
        AtomicReferenceArray<Object[]> swap = new AtomicReferenceArray<>(64);
        List<Throwable> errors = Collections.synchronizedList(new ArrayList<>());
        Thread[] all = new Thread[threads];
        for (int t = 0; t < threads; t++) {
            int id = t;
            (all[t] = new Thread(() -> {
                try {
                    Random r = new Random(id);
                    Tree kept = new Tree(10, id);
                    for (int round = 0; round < 25; round++) {
                        Tree tmp = new Tree(8, round * 100L + id);
                        nodes.addAndGet(tmp.check(round * 100L + id));
                        StringBuilder sb = new StringBuilder();
                        for (int i = 0; i < 300; i++) sb.append(i).append(',');
                        strings.addAndGet(sb.toString().split(",").length);
                        for (int i = 0; i < 200; i++) {
                            shared.put(r.nextInt(2000), "v" + id + ":" + i);
                            Object[] mine = {id, new long[] {i, ~i}, "s" + i};
                            Object[] old = swap.getAndSet(r.nextInt(64), mine);
                            if (old != null) { long[] pair = (long[]) old[1]; if (pair[0] != ~pair[1] || !old[2].equals("s" + pair[0])) throw new IllegalStateException("pair"); }
                        }
                        byte[] big = new byte[100_000 + r.nextInt(300_000)];
                        big[big.length - 1] = 1;
                        if (round % 8 == 0) Runtime.getRuntime().gc();
                    }
                    nodes.addAndGet(kept.check(id));
                } catch (Throwable e) {
                    errors.add(e);
                }
            })).start();
        }
        for (Thread t : all) t.join();
        System.out.println(errors + " " + nodes + " " + strings);
        System.out.println(shared.entrySet().stream().allMatch(e -> e.getValue().startsWith("v") && e.getKey() < 2000));
        List<int[]> hold = new ArrayList<>();
        long sum = 0;
        for (int i = 0; i < 4000; i++) { int[] a = new int[2000]; a[i % 2000] = i; if (i % 40 == 0) hold.add(a); }
        for (int i = 0; i < hold.size(); i++) sum += hold.get(i)[(i * 40) % 2000];
        System.out.println(hold.size() + " " + sum);
        int caught = 0;
        for (int i = 0; i < 3; i++) try { long[][] huge = new long[1000][]; for (int k = 0; k < 1000; k++) huge[k] = new long[250_000_000]; } catch (OutOfMemoryError e) { caught++; }
        System.out.println(caught + " " + new Tree(5, 1).check(1));
        Object chain = null;
        for (int i = 0; i < 300_000; i++) chain = new Object[] {chain, i};
        Runtime.getRuntime().gc();
        int length = 0;
        for (Object o = chain; o != null; o = ((Object[]) o)[0]) length++;
        System.out.println(length);
    }
}
