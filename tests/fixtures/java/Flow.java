import java.util.*;

/** Control flow: switches, labels, and what happens in `finally`. */
public class Flow {
    enum Day { MON, TUE, SAT, SUN }
    sealed interface Expr permits Num, Add, Mul, Neg { }
    record Num(int v) implements Expr { }
    record Add(Expr a, Expr b) implements Expr { }
    record Mul(Expr a, Expr b) implements Expr { }
    record Neg(Expr e) implements Expr { }

    static int eval(Expr e) {
        if (e instanceof Num n) return n.v();
        if (e instanceof Add a) return eval(a.a()) + eval(a.b());
        if (e instanceof Mul m) return eval(m.a()) * eval(m.b());
        if (e instanceof Neg n && n.e() instanceof Num v) return -v.v();
        if (e instanceof Neg n) return -eval(n.e());
        throw new AssertionError();
    }

    static String kind(Day d) { return switch (d) { case SAT, SUN -> "weekend"; case MON -> { String s = "start"; yield s + "!"; } default -> "day"; }; }
    static int sparse(int i) { switch (i) { case -1000000: return 1; case 0: return 2; case 7: return 3; case 1000000: return 4; case Integer.MIN_VALUE: return 5; case Integer.MAX_VALUE: return 6; default: return 0; } }
    static int packed(int i) { int r = 0; switch (i) { case 1: r += 1; case 2: r += 2; break; case 3: r += 3; case 4: r += 4; default: r += 100; } return r; }
    static String text(String s) { switch (s) { case "Aa": return "first"; case "BB": return "second"; case "": return "empty"; case "long text": return "long"; default: return "none"; } }

    @SuppressWarnings("finally")
    static int last() { try { return 1; } finally { return 2; } }
    static int order(StringBuilder log) { int x = 1; try { log.append("t"); return x; } finally { x = 5; log.append("f"); } }
    static String nested(int how) {
        StringBuilder log = new StringBuilder();
        outer:
        for (int i = 0; i < 3; i++) {
            try {
                try {
                    if (how == 0) continue;
                    if (how == 1) break outer;
                    if (how == 2) throw new IllegalArgumentException("i" + i);
                    if (how == 3) { int[] a = {}; a[i] = 1; }
                    log.append("body");
                } catch (IllegalArgumentException e) {
                    log.append(e.getMessage());
                    if (i == 1) throw new IllegalStateException(e);
                } finally {
                    log.append("F").append(i);
                }
            } catch (IllegalStateException | ArrayIndexOutOfBoundsException e) {
                log.append(e.getClass().getSimpleName().charAt(0));
            }
        }
        return log.toString();
    }

    static class Res implements AutoCloseable { final String n; final StringBuilder log; Res(String n, StringBuilder log) { this.n = n; this.log = log; log.append("+" + n); } public void close() { log.append("-" + n); if (n.equals("bad")) throw new IllegalStateException("close " + n); } }

    public static void main(String[] args) {
        System.out.println(eval(new Add(new Num(2), new Mul(new Num(3), new Neg(new Num(4))))) + " " + eval(new Neg(new Add(new Num(1), new Num(1)))));
        for (Day d : Day.values()) System.out.print(kind(d) + " ");
        for (int i : new int[] {-1000000, 0, 7, 1000000, Integer.MIN_VALUE, Integer.MAX_VALUE, 5}) System.out.print(sparse(i));
        for (int i = 0; i < 6; i++) System.out.print(" " + packed(i));
        for (String s : new String[] {"Aa", "BB", "", "long text", "C#"}) System.out.print(" " + text(s));
        System.out.println();
        StringBuilder log = new StringBuilder();
        System.out.println(last() + " " + order(log) + log);
        for (int i = 0; i < 5; i++) System.out.print(nested(i) + " ");
        System.out.println();
        log.setLength(0);
        try (Res a = new Res("a", log); Res b = new Res("bad", log); Res c = new Res("c", log)) { log.append("!"); throw new RuntimeException("body"); } catch (RuntimeException e) { System.out.println(log + " " + e.getMessage() + " " + Arrays.toString(e.getSuppressed())); }
        int n = 0;
        do { n++; if (n == 3) continue; if (n > 5) break; } while (n < 10);
        found:
        { for (int i = 0; ; i++) for (int j = 0; j < i; j++) if (i * j == 42) { System.out.println(n + " " + i + " " + j); break found; } }
        double nan = Double.NaN;
        System.out.println((nan < 1) + "" + (nan > 1) + (nan == nan) + (nan != nan) + !(nan >= 1) + (0.0 == -0.0) + (1.0f / 0 > 1e300) + Float.isNaN(0f / 0));
        long big = 1L << 40;
        System.out.println((big > Integer.MAX_VALUE ? "big" : "small") + ((int) big == 0) + (big >>> 38) + (-big >> 38) + ((byte) 300) + ((char) 65601) + ((short) -40000) + (int) 3e10 + (long) Float.NaN + (int) -2.9);
        int i = 5;
        i = i++ + ++i;
        i += 3.7;
        i <<= 33;
        System.out.println(i + " " + (i ^= 0xff) + " " + (~i) + " " + (-7 / 2) + (-7 % 2) + (-7 >> 1) + (-7 >>> 28) + " " + (5 & 3 | 4 ^ 1));
        boolean t = true, f = false;
        System.out.println((t & f) + "" + (t | f) + (t ^ t) + (f && 1 / 0 > 0) + (t || 1 / 0 > 0) + (t ? f ? 1 : 2 : 3));
    }
}
