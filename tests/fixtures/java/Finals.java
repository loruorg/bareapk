import java.util.concurrent.atomic.AtomicInteger;

/** Makes more objects with a finalizer than the heap has room for, faster than one thread can finalize them. */
public class Finals {
    static final int COUNT = 700_000;
    static final AtomicInteger done = new AtomicInteger();

    static class One {
        final byte[] data = new byte[400];

        @Override
        protected void finalize() {
            done.incrementAndGet();
        }
    }

    static long make() {
        long sum = 0;
        for (int i = 0; i < COUNT; i++) sum += new One().data.length;
        return sum;
    }

    public static void main(String[] args) throws Exception {
        System.out.println(make());
        // A few can stay, because an old word somewhere looks like their address.
        for (int i = 0; i < 1000 && done.get() < COUNT - 100; i++) {
            // `System.gc` waits for a call of `runFinalization` on Android.
            Runtime.getRuntime().gc();
            Thread.sleep(10);
        }
        int count = done.get();
        System.out.println(count >= COUNT - 100 ? "all" : "only " + count);
    }
}
