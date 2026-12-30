import java.io.*;
import java.util.*;

/** Exceptions: causes, traces as text, deep recursion, and recovery. */
public class Failures {
    static class Own extends Exception { final int code; Own(String m, int code, Throwable cause) { super(m, cause); this.code = code; } @Override public String toString() { return "Own(" + code + ", " + getMessage() + ")"; } }
    static class Quiet extends RuntimeException { Quiet() { super("quiet", null, false, false); } }
    static int depth;
    static void forever() { depth++; forever(); }
    static int count(int n) { return n == 0 ? 0 : 1 + count(n - 1); }
    static void level1() throws Own { try { level2(); } catch (IOException e) { throw new Own("wrapped", 7, e); } }
    static void level2() throws IOException { try { Object o = null; o.hashCode(); } catch (NullPointerException e) { IOException x = new IOException("io"); x.initCause(e); throw x; } }
    static String trace(Throwable t) { StringWriter w = new StringWriter(); t.printStackTrace(new PrintWriter(w)); return w.toString(); }
    static int side(StringBuilder s, int v) { s.append(v); if (v == 3) throw new IllegalStateException(); return v; }

    public static void main(String[] args) throws Exception {
        try { level1(); } catch (Own e) { System.out.println(e + " " + e.code + " " + e.getCause().getMessage() + " " + e.getCause().getCause().getClass().getSimpleName()); String[] lines = trace(e).split("\n"); System.out.println(lines[0] + "|" + lines[1].trim() + "|" + Arrays.stream(lines).filter(l -> l.startsWith("Caused by")).map(l -> l.split(":")[1]).toList() + "|" + Arrays.stream(lines).anyMatch(l -> l.matches("\\t\\.\\.\\. \\d+ more"))); }
        for (int i = 0; i < 3; i++) { depth = 0; try { forever(); } catch (StackOverflowError e) { System.out.println(depth > 1000); } } System.out.println(count(3000));
        Throwable s = new Exception("main"); s.addSuppressed(new RuntimeException("one")); s.addSuppressed(new Own("two", 1, null)); System.out.println(s.getSuppressed().length + " " + trace(s).contains("Suppressed: Own(1, two)")); try { s.addSuppressed(s); } catch (IllegalArgumentException e) { System.out.println("self"); } try { s.initCause(s); } catch (IllegalArgumentException e) { System.out.println("cause"); } try { new Exception("x", null).initCause(new Error()); } catch (IllegalStateException e) { System.out.println("set"); }
        Quiet q = new Quiet(); q.addSuppressed(new Error()); System.out.println(q.getStackTrace().length + " " + q.getSuppressed().length);
        List<Runnable> all = List.of(() -> { int[] a = new int[2]; a[2] = 1; }, () -> { Object o = "s"; Integer i = (Integer) o; }, () -> { System.out.print(1 / (args.length)); }, () -> { System.out.print(5L % (long) args.length); }, () -> { "abc".charAt(5); }, () -> { "abc".substring(2, 1); }, () -> { new ArrayList<>().get(0); }, () -> { Enum.valueOf(Thread.State.class, "NOPE"); }, () -> { throw null; }, () -> { new LinkedList<>().getFirst(); }, () -> { List.of(1, 2).iterator().remove(); }, () -> { Integer n = null; int x = n; }, () -> { Object[] o = new Integer[1]; o[0] = "s"; }, () -> { synchronized ((Object) null) { } }, () -> { new PriorityQueue<>(0); }, () -> { Thread.currentThread().setPriority(99); }, () -> { UUID.fromString("x"); }, () -> { assert args.length > 5 : "off"; });
        for (Runnable r : all) try { r.run(); System.out.print("none "); } catch (RuntimeException | AssertionError e) { System.out.print(e.getClass().getSimpleName() + " "); } System.out.println();
        StringBuilder b = new StringBuilder(); try { int[] a = {side(b, 1), side(b, 2), side(b, 3), side(b, 4)}; } catch (IllegalStateException e) { System.out.println(b); } int x = 1; try { x = side(b, 3) + (x = 5); } catch (IllegalStateException e) { System.out.println(x); } try { x = (x = 6) + side(b, 3); } catch (IllegalStateException e) { System.out.println(x); }
        try { try { throw new IOException("a"); } finally { try { throw new IllegalStateException("b"); } catch (IllegalStateException e) { System.out.print("inner "); } } } catch (IOException e) { System.out.println(e.getMessage()); } try (Closeable none = null) { System.out.println("null resource"); } PrintStream old = System.err; ByteArrayOutputStream err = new ByteArrayOutputStream(); System.setErr(new PrintStream(err)); Thread t = new Thread(() -> { throw new Quiet(); }, "T"); t.setUncaughtExceptionHandler(null); Thread.UncaughtExceptionHandler d = Thread.getDefaultUncaughtExceptionHandler(); StringBuffer got = new StringBuffer(); Thread.setDefaultUncaughtExceptionHandler((th, e) -> got.append(th.getName()).append(e.getMessage())); t.start(); t.join(); Thread.setDefaultUncaughtExceptionHandler(d); System.setErr(old); System.out.println(got);
        Runtime.getRuntime().addShutdownHook(new Thread(() -> { })); System.out.println(new Error().getLocalizedMessage() + " " + new Exception(new Own("in", 2, null)).getMessage() + " " + new Exception((Throwable) null).getMessage() + " " + new AssertionError(5).getMessage() + new AssertionError("m", s).getCause().getMessage()); StackTraceElement e = new Throwable().getStackTrace()[0]; System.out.println(e.getMethodName() + e.getClassName() + " " + e.isNativeMethod());
    }
}
