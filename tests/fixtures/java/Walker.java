import java.util.*;
import java.util.concurrent.*;
import java.util.stream.*;

/** Stack traces and `StackWalker`. */
public class Walker {
    interface Step { List<String> go(int n); }

    static List<String> walk(int n) {
        if (n > 0) return new Inner().down(n - 1);
        return StackWalker.getInstance(StackWalker.Option.RETAIN_CLASS_REFERENCE).walk(s -> s.map(f -> f.getDeclaringClass().getSimpleName() + "." + f.getMethodName() + ":" + (f.getLineNumber() > 0)).collect(Collectors.toList()));
    }

    static class Inner { List<String> down(int n) { return walk(n); } }

    static Class<?> caller() { return StackWalker.getInstance(StackWalker.Option.RETAIN_CLASS_REFERENCE).getCallerClass(); }

    static class Asks { static Class<?> ask() { return caller(); } }

    static void fails(int n) { if (n == 0) throw new IllegalStateException("deep"); fails(n - 1); }

    public static void main(String[] args) throws Exception {
        List<String> frames = walk(3);
        System.out.println(frames.size() + " " + frames);
        System.out.println(Asks.ask().getSimpleName());
        System.out.println(StackWalker.getInstance().walk(s -> s.limit(1).map(StackWalker.StackFrame::toStackTraceElement).map(StackTraceElement::getMethodName).findFirst()).get());
        try {
            fails(5);
        } catch (IllegalStateException e) {
            StackTraceElement[] t = e.getStackTrace();
            System.out.println(t.length + " " + t[0].getMethodName() + " " + t[0].getClassName() + " " + t[0].getFileName() + " " + (t[0].getLineNumber() == t[1].getLineNumber()) + " " + t[6].getMethodName());
            e.setStackTrace(new StackTraceElement[] {new StackTraceElement("A", "b", "C.java", 5), new StackTraceElement("N", "m", null, -2)});
            System.out.println(Arrays.toString(e.getStackTrace()));
        }
        CountDownLatch in = new CountDownLatch(1), out = new CountDownLatch(1);
        Thread t = new Thread(new Runnable() { @Override public void run() { waits(); } void waits() { in.countDown(); try { out.await(); } catch (InterruptedException e) { } } }, "waiter");
        t.start();
        in.await();
        while (t.getState() != Thread.State.WAITING) Thread.sleep(1);
        System.out.println(Arrays.stream(t.getStackTrace()).anyMatch(e -> e.getMethodName().equals("waits")) + " " + Thread.getAllStackTraces().containsKey(t) + " " + t.getName());
        Thread main = Thread.currentThread(), first[] = new Thread[1];
        System.out.println(Arrays.stream(Thread.getAllStackTraces().get(main)).anyMatch(e -> e.getMethodName().equals("main")) + " " + main.getThreadGroup().enumerate(first) + " " + (first[0] == main));
        out.countDown();
        t.join();
        System.out.println(t.getStackTrace().length + " " + t.getState());
        System.out.println(Thread.currentThread().getStackTrace()[1].getMethodName().equals("main") || Thread.currentThread().getStackTrace()[2].getMethodName().equals("main"));
    }
}
