import java.io.*;
import java.util.*;

/** Throwing, catching, finally, causes, suppressed exceptions and stack traces. */
public class Exceptions {
    static class Res implements AutoCloseable {
        final String n; final boolean fail;
        Res(String n, boolean fail) { this.n = n; this.fail = fail; System.out.println("open " + n); }
        public void close() { System.out.println("close " + n); if (fail) throw new IllegalStateException("close " + n); }
    }
    static class Custom extends Exception { final int code; Custom(String m, int code, Throwable c) { super(m, c); this.code = code; } }
    static class Bad { static int v = Integer.parseInt("x"); }

    static int order(int n) {
        StringBuilder s = new StringBuilder();
        try {
            s.append("t");
            if (n == 1) throw new RuntimeException("r");
            if (n == 2) throw new Error("e");
            if (n == 3) return s.append("return").length();
        } catch (RuntimeException e) {
            s.append("c");
        } finally {
            s.append("f");
            System.out.println(s);
        }
        return -1;
    }
    @SuppressWarnings("finally")
    static int override() { try { return 1; } finally { return 2; } }
    static void deep(int n) throws Custom { if (n == 0) throw new Custom("deep", 7, new IOException("io")); deep(n - 1); }

    static String test(Runnable r) {
        try { r.run(); return "none"; } catch (Throwable t) { return t.getClass().getName(); }
    }
    static int depth;
    static void recurse() { depth++; recurse(); }

    public static void main(String[] args) {
        order(0); order(1); order(3);
        try { order(2); } catch (Error e) { System.out.println("error " + e.getMessage()); }
        System.out.println(override());
        try (Res a = new Res("a", true); Res b = new Res("b", true)) {
            System.out.println("body");
            throw new IllegalArgumentException("body");
        } catch (RuntimeException e) {
            System.out.println(e + " " + Arrays.toString(e.getSuppressed()));
        }
        try { deep(3); } catch (Custom e) {
            System.out.println(e.getMessage() + e.code + e.getCause());
            StackTraceElement[] st = e.getStackTrace();
            for (StackTraceElement t : st) if (t.getClassName().startsWith("Exceptions")) System.out.println(t);
            StringWriter w = new StringWriter();
            e.printStackTrace(new PrintWriter(w));
            String[] lines = w.toString().split("\n");
            System.out.println(lines[0] + "|" + lines[1].trim());
        }
        Object[] strings = new String[1];
        System.out.println(test(() -> { Object o = null; o.hashCode(); }));
        System.out.println(test(() -> { strings[0] = 1; }));
        System.out.println(test(() -> { int[] a = new int[2]; a[2] = 1; }));
        System.out.println(test(() -> { int[] a = new int[-1]; }));
        System.out.println(test(() -> { Object o = "s"; Integer i = (Integer) o; }));
        System.out.println(test(() -> { Integer i = null; int j = i; }));
        System.out.println(test(() -> { "abc".substring(5); }));
        System.out.println(test(() -> { List.of(1).add(2); }));
        System.out.println(test(() -> { new ArrayList<>().iterator().next(); }));
        System.out.println(test(() -> { throw null; }));
        System.out.println(test(() -> System.out.println(Bad.v)));
        System.out.println(test(() -> System.out.println(Bad.v)));
        System.out.println(test(() -> { List<Integer> l = new ArrayList<>(List.of(1, 2, 3)); for (Integer i : l) l.remove(i); }));
        System.out.println(test(Exceptions::recurse) + (depth > 1000));
        depth = 0;
        System.out.println(test(Exceptions::recurse) + (depth > 1000));
        Throwable chain = new RuntimeException(new IllegalStateException("inner"));
        System.out.println(chain.getMessage() + " " + chain.getCause().getMessage());
        Throwable t = new Throwable("no trace", null, false, false) {};
        System.out.println(t.getStackTrace().length + t.getMessage());
        try { Object x = List.of(1, 2); ((List<Object>) x).set(0, 1); } catch (UnsupportedOperationException e) { System.out.println("unsupported"); }
        Thread th = new Thread(() -> { throw new IllegalStateException("in thread"); }, "worker");
        th.setUncaughtExceptionHandler((w, e) -> System.out.println(w.getName() + " " + e));
        th.start();
        try { th.join(); } catch (InterruptedException e) { }
        assertion();
    }
    static void assertion() { try { throw new AssertionError(3.5); } catch (AssertionError e) { System.out.println(e); } }
}
