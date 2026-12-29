import java.util.*;

/** Classes, interfaces, inheritance, static initializers, inner classes. */
public class Objects1 {
    static StringBuilder log = new StringBuilder();

    static class A {
        static { log.append("A;"); }
        int x = 1;
        A() { log.append("A()").append(name()).append(';'); init(); }
        void init() { x = 10; }
        String name() { return "a" + x; }
        static String who() { return "A.who"; }
        public String toString() { return "A[" + x + "]"; }
    }

    static class B extends A {
        static final int CONSTANT = 5;
        static int counter = next();
        static { log.append("B;"); }
        static int next() { log.append("next;"); return 7; }
        int y = 2;
        B() { super(); log.append("B()").append(name()).append(';'); }
        B(int y) { this(); this.y = y; }
        @Override void init() { super.init(); y = 20; }
        @Override String name() { return "b" + x + "," + y + "<" + super.name() + ">"; }
        static String who() { return "B.who"; }
    }

    interface Shape { double area(); default String text() { return getClass().getSimpleName() + " " + area(); } }
    interface Named { String SOME = "some"; default String text() { return "named"; } static Named of() { return new Named() {}; } }
    record Square(double side) implements Shape { public double area() { return side * side; } }
    record Pair<X, Y>(X first, Y second) { Pair { if (first == null) throw new IllegalArgumentException("first"); } }
    static class Both implements Shape, Named {
        public double area() { return 1; }
        public String text() { return Shape.super.text() + "/" + Named.super.text() + "/" + SOME; }
    }

    interface Left { default int f() { return 1; } }
    interface Right extends Left { default int f() { return 2; } }
    static class Diamond implements Left, Right {}
    static abstract class Half implements Comparable<Half> { abstract int v(); public int compareTo(Half o) { return v() - o.v(); } }

    enum Op {
        ADD("+") { int apply(int a, int b) { return a + b; } },
        MUL("*") { int apply(int a, int b) { return a * b; } };
        final String sign;
        Op(String sign) { this.sign = sign; }
        abstract int apply(int a, int b);
    }

    class Inner {
        int z = outer * 2;
        class Deep { int sum() { return z + outer; } }
    }
    int outer = 21;

    static int overload(Object o) { return 1; }
    static int overload(String s) { return 2; }
    static int overload(Integer i) { return 3; }
    static int overload(int i) { return 4; }
    static int overload(long l) { return 5; }
    static int overload(int... many) { return 6; }

    public static void main(String[] args) {
        System.out.println(B.CONSTANT + log.toString());
        B b = new B(9);
        System.out.println(log);
        System.out.println(b + " " + b.name() + " " + ((A) b).name() + " " + A.who() + " " + B.who() + " " + B.counter);
        System.out.println(new Square(3).text() + " " + new Both().text() + " " + Named.of().text() + " " + new Diamond().f());
        Pair<String, Integer> p = new Pair<>("k", 5);
        System.out.println(p + " " + p.equals(new Pair<>("k", 5)) + " " + (p.hashCode() == new Pair<>("k", 5).hashCode()) + " " + p.first());
        try { new Pair<>(null, 1); } catch (IllegalArgumentException e) { System.out.println(e); }
        for (Op op : Op.values()) System.out.println(op + op.sign + op.apply(6, 7) + op.ordinal() + op.getDeclaringClass() + Op.valueOf("ADD").compareTo(op));
        try { Op.valueOf("SUB"); } catch (IllegalArgumentException e) { System.out.println(e.getMessage()); }
        Objects1 o = new Objects1();
        Objects1.Inner.Deep d = o.new Inner().new Deep();
        System.out.println(d.sum());
        char c = 'c'; short s = 3; byte y = 1;
        System.out.println("" + overload(null == null ? (Object) "x" : 1) + overload("x") + overload(5) + overload(5L) + overload(c) + overload(s) + overload(y) + overload((Integer) 5) + overload() + overload(1, 2));
        int[] captured = {0};
        Runnable r = () -> captured[0] += o.outer;
        r.run(); r.run();
        System.out.println(captured[0]);
        Half[] halves = new Half[3];
        for (int i = 0; i < 3; i++) { final int v = (i * 7) % 3; halves[i] = new Half() { int v() { return v; } public String toString() { return "h" + v; } }; }
        Arrays.sort(halves);
        System.out.println(Arrays.toString(halves));
        Object any = 5;
        System.out.println(any instanceof Integer n && n > 4 ? "big" + n : "no");
        String kind = switch (Op.MUL) { case ADD -> "add"; case MUL -> { String t = "m"; yield t + "ul"; } };
        System.out.println(kind);
        System.out.println(sw("one") + sw("two") + sw("Aa") + sw("BB") + sw("zzz") + dense(3) + dense(9) + sparse(-1000) + sparse(1 << 20) + sparse(4));
        EnumMap<Op, Integer> m = new EnumMap<>(Op.class);
        m.put(Op.MUL, 2); m.put(Op.ADD, 1);
        System.out.println(m + " " + EnumSet.allOf(Op.class) + EnumSet.noneOf(Op.class));
        Object[] arrays = {new int[2][3], new String[0], new long[1][][], new Op[1], int.class, void.class, Map.Entry.class};
        for (Object a : arrays) System.out.println((a instanceof Class<?> k ? k : a.getClass()) + " " + (a instanceof Class<?> k ? k : a.getClass()).getSimpleName());
        System.out.println(int[].class.getSuperclass() + " " + new int[0].getClass().getInterfaces().length + (new int[1] instanceof Cloneable));
        label:
        for (int i = 0; i < 5; i++) for (int j = 0; j < 5; j++) { if (j == 3) continue label; if (i == 2) break label; System.out.print(i * j); }
        System.out.println();
    }

    static int sw(String s) { switch (s) { case "one": return 1; case "two": return 2; case "Aa": return 3; case "BB": return 4; default: return 0; } }
    static int dense(int i) { switch (i) { case 1: return 1; case 2: case 3: return 23; case 4: return 4; default: return -1; } }
    static int sparse(int i) { switch (i) { case -1000: return 1; case 4: return 2; case 1 << 20: return 3; default: return -1; } }
}
