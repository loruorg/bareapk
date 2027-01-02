import java.util.concurrent.CountDownLatch;
import java.util.function.Function;

/** Runs in two processes at the same time in the test `processes.rs`. As a program it has only itself to ask. */
public class Processes {
    /** Each process has a number of its own here. */
    static int count;
    /** Calls {@link #answer} in the other process. */
    static Function<String, String> other = Processes::answer;

    static void use(Function<String, String> way) {
        other = way;
    }

    /** Asks the other process, which asks this one again, until the text is long enough. */
    static String answer(String text) {
        count++;
        StringBuilder own = new StringBuilder();
        for (int i = 0; i < 100; i++) own.append(text);
        if (own.length() != 100 * text.length()) throw new IllegalStateException("a text is damaged");
        return text.length() < 8 ? "(" + other.apply(text + "+") + ")" : text;
    }

    /** The other process gets no exception as an object, because it has another class for it. */
    static String fail(String text) {
        throw new IllegalArgumentException(text);
    }

    private static final Object LOCK = new Object();

    /** Starts two threads that end only with the app: one has the lock, and one waits for it. */
    static String hold(String text) throws InterruptedException {
        CountDownLatch has = new CountDownLatch(1);
        new Thread(() -> {
            synchronized (LOCK) {
                has.countDown();
                try {
                    Thread.sleep(Long.MAX_VALUE);
                } catch (Throwable e) {
                    count = -1;
                } finally {
                    count = -2;
                }
            }
        }).start();
        has.await();
        new Thread(() -> {
            synchronized (LOCK) {
                count = -3;
            }
        }).start();
        return text;
    }

    /** Has a lock and never ends by itself. */
    static String spin(String text) {
        try {
            synchronized (Processes.class) {
                while (true) Thread.yield();
            }
        } finally {
            count = -4;
        }
    }

    /** Needs both locks. */
    static String take(String text) {
        synchronized (LOCK) {
            synchronized (Processes.class) {
                return text + count;
            }
        }
    }

    public static void main(String[] args) {
        System.out.println("count " + count + " after " + answer("abc"));
        System.out.println("count " + count);
    }
}
