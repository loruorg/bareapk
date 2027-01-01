import java.lang.ref.*;
import java.util.*;

/** Weak, soft and phantom references, their queues, and maps that forget. */
public class References {
    static class Big { final byte[] data = new byte[1000]; final int id; Big(int id) { this.id = id; } }
    static class Closes { static int finalized; @SuppressWarnings("deprecation") @Override protected void finalize() { synchronized (Closes.class) { finalized++; } } }

    static void collect(java.util.function.BooleanSupplier done) throws InterruptedException {
        // Other threads clean up, and on a busy computer they wait for a processor.
        long end = System.nanoTime() + 20_000_000_000L;
        while (!done.getAsBoolean() && System.nanoTime() < end) { Runtime.getRuntime().gc(); System.runFinalization(); Thread.sleep(2); }
    }
    static List<WeakReference<Big>> weak(ReferenceQueue<Big> q, int n) { List<WeakReference<Big>> l = new ArrayList<>(); for (int i = 0; i < n; i++) l.add(new WeakReference<>(new Big(i), q)); return l; }
    static void finalizers(int n) { for (int i = 0; i < n; i++) new Closes(); }
    static Reference<?> phantom(ReferenceQueue<Object> q) { return new PhantomReference<>(new Object(), q); }
    static void fill(WeakHashMap<Object, Integer> m) { for (int i = 0; i < 100; i++) m.put(new Object(), i); }
    static void clean(Cleaner c, int[] count) { for (int i = 0; i < 10; i++) c.register(new Object(), () -> { synchronized (count) { count[0]++; } }); }

    public static void main(String[] args) throws Exception {
        ReferenceQueue<Big> q = new ReferenceQueue<>();
        Big kept = new Big(500);
        WeakReference<Big> strong = new WeakReference<>(kept, q);
        List<WeakReference<Big>> list = weak(q, 50);
        collect(() -> list.stream().allMatch(r -> r.get() == null));
        System.out.println(list.stream().filter(r -> r.get() == null).count() + " " + (strong.get() == kept));
        Set<Reference<?>> seen = new HashSet<>();
        for (int i = 0; i < 500 && seen.size() < 50; i++) { Reference<?> r = q.remove(10); if (r != null) seen.add(r); }
        System.out.println(seen.size() + " " + seen.containsAll(list) + " " + (q.poll() == null) + " " + kept.id);
        ReferenceQueue<Object> pq = new ReferenceQueue<>();
        Reference<?> ph = phantom(pq);
        System.out.println(ph.get());
        Reference<?>[] got = new Reference<?>[1];
        collect(() -> (got[0] = got[0] == null ? pq.poll() : got[0]) != null);
        System.out.println(got[0] == ph);
        finalizers(100);
        collect(() -> { synchronized (Closes.class) { return Closes.finalized == 100; } });
        System.out.println(Closes.finalized);
        WeakHashMap<Object, Integer> map = new WeakHashMap<>();
        Object key = new Object();
        map.put(key, -1);
        fill(map);
        collect(() -> map.size() == 1);
        System.out.println(map.size() + " " + map.get(key));
        int[] count = new int[1];
        Cleaner c = Cleaner.create();
        clean(c, count);
        collect(() -> { synchronized (count) { return count[0] == 10; } });
        System.out.println(count[0]);
        Object now = new Object();
        Cleaner.Cleanable one = c.register(now, () -> System.out.println("cleaned once"));
        one.clean();
        one.clean();
        SoftReference<Big> soft = new SoftReference<>(new Big(3));
        Runtime.getRuntime().gc();
        System.out.println(soft.get() != null && soft.get().id == 3);
        soft.clear();
        System.out.println(soft.get() + " " + strong.refersTo(kept) + " " + strong.enqueue());
        Reference.reachabilityFence(key);
        Reference.reachabilityFence(now);
    }
}
