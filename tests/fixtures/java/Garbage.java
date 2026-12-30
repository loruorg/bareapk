import java.lang.ref.*;
import java.util.*;
import java.util.concurrent.*;

/** Garbage collection with many threads, references, finalizers and cleaners. */
public class Garbage {
    static class Node { Node left, right; int v; byte[] pad; Node(int v, Node l, Node r) { this.v = v; left = l; right = r; pad = new byte[v % 50]; } int sum() { return v + (left == null ? 0 : left.sum() + right.sum()); } }
    static Node tree(int d) { return d == 0 ? new Node(1, null, null) : new Node(d, tree(d - 1), tree(d - 1)); }
    static final CountDownLatch finalized = new CountDownLatch(5);
    static class Fin { protected void finalize() { finalized.countDown(); } }
    static void drop() { for (int i = 0; i < 5; i++) new Fin(); }
    static WeakReference<Object> weak(ReferenceQueue<Object> q) { return new WeakReference<>(new Object(), q); }

    // In a method of its own, because a variable without a use can hold its object until the method ends.
    static void fill() {
        try { byte[][] huge = new byte[1000][]; for (int i = 0; i < 1000; i++) huge[i] = new byte[50 << 20]; System.out.println("no limit"); } catch (OutOfMemoryError e) { System.out.println("out of memory"); }
    }

    // Small objects fill the last block too, so the error itself needs room that the program does not get.
    static void crowd() {
        List<Throwable> errors = new ArrayList<>();
        for (int round = 0; round < 3; round++) {
            Object[] last = null;
            List<byte[]> most = new ArrayList<>(1000);
            try { while (true) most.add(new byte[1 << 20]); } catch (OutOfMemoryError e) { for (int i = 0; i < 4; i++) most.remove(most.size() - 1); }
            try { while (true) last = new Object[] {last, new byte[16]}; } catch (OutOfMemoryError e) { last = null; errors.add(e); }
        }
        System.out.println("full " + errors.size() + " " + (errors.get(2).getMessage() != null));
    }

    public static void main(String[] args) throws Exception {
        Node keep = tree(14); int want = keep.sum(); long total = 0;
        for (int i = 0; i < 60; i++) total += tree(10).sum();
        System.out.println(total + " " + (keep.sum() == want));
        List<Thread> ts = new ArrayList<>(); int[] sums = new int[6]; Map<Integer, String> shared = new ConcurrentHashMap<>();
        for (int t = 0; t < 6; t++) { int n = t; Thread th = new Thread(() -> { List<Object> live = new ArrayList<>(); for (int i = 0; i < 30000; i++) { Object o = switch (i % 5) { case 0 -> new int[i % 100]; case 1 -> "s" + i; case 2 -> new Object[] {i, live.isEmpty() ? null : live.get(live.size() - 1)}; case 3 -> new long[i % 30]; default -> new Node(i % 7, null, null); }; if (i % 10 == 0) live.add(o); if (live.size() > 500) live.subList(0, 250).clear(); if (i % 100 == 0) shared.put(i, "v" + i); if (o instanceof String s) sums[n] += s.length(); } }); th.start(); ts.add(th); }
        for (Thread t : ts) t.join(); System.out.println(Arrays.toString(sums) + shared.size() + shared.get(29900) + (keep.sum() == want));
        ReferenceQueue<Object> q = new ReferenceQueue<>(); WeakReference<Object> w = weak(q); for (int i = 0; i < 50 && w.get() != null; i++) { Runtime.getRuntime().gc(); Thread.sleep(2); } System.out.println(w.get() + " " + (q.remove(5000) == w));
        Object strong = new Object(); WeakReference<Object> w2 = new WeakReference<>(strong); SoftReference<Object> soft = new SoftReference<>(new Object()); Runtime.getRuntime().gc(); System.out.println((w2.get() == strong) + " " + (soft.get() != null));
        drop(); for (int i = 0; i < 100 && finalized.getCount() > 0; i++) { Runtime.getRuntime().gc(); System.runFinalization(); Thread.sleep(2); } System.out.println(finalized.getCount());
        WeakHashMap<Object, Integer> wm = new WeakHashMap<>(); for (int i = 0; i < 100; i++) wm.put(new Object(), i); Object k = new Object(); wm.put(k, -1); for (int i = 0; i < 50 && wm.size() > 1; i++) { Runtime.getRuntime().gc(); Thread.sleep(2); } System.out.println(wm.size() < 5 ? "cleared " + wm.get(k) : "full " + wm.size());
        CountDownLatch cleaned = new CountDownLatch(1); Cleaner cleaner = Cleaner.create(); register(cleaner, cleaned); for (int i = 0; i < 100 && cleaned.getCount() > 0; i++) { Runtime.getRuntime().gc(); cleaned.await(5, TimeUnit.MILLISECONDS); } System.out.println(cleaned.getCount());
        PhantomReference<Object> ph = new PhantomReference<>(new Object(), q); System.out.println(ph.get());
        fill(); crowd();
        List<byte[]> arrays = new ArrayList<>(); for (int i = 0; i < 200; i++) { byte[] b = new byte[100_000 + i]; b[i] = 1; b[b.length - 1] = 2; if (i % 4 == 0) arrays.add(b); } int ok = 0; for (byte[] b : arrays) if (b[b.length - 1] == 2 && b[b.length - 100_000] == 1) ok++; System.out.println(ok);
        StringBuilder s = new StringBuilder(); for (int i = 0; i < 20000; i++) { s.append(i % 10); if (s.length() > 5000) s.delete(0, 2500); } System.out.println(s.length() + " " + s.toString().hashCode()); Runtime r = Runtime.getRuntime(); System.out.println(r.totalMemory() > 0 && r.maxMemory() >= r.totalMemory() && r.freeMemory() >= 0);
    }
    static void register(Cleaner c, CountDownLatch l) { c.register(new Object(), l::countDown); }
}
