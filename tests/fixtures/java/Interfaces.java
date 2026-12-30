import java.util.*;
import java.util.function.*;

/** Default methods, bridges, and which method a call finds. */
public class Interfaces {
    interface A { default String who() { return "A"; } default String both() { return "A.both"; } static String make() { return "A.make"; } }
    interface B extends A { default String who() { return "B>" + A.super.who(); } }
    interface C extends A { }
    interface D { default String both() { return "D.both"; } private String hidden() { return "hidden"; } default String show() { return hidden(); } }
    static class One implements B, C { }
    static class Two implements A, D { public String both() { return A.super.both() + D.super.both(); } }
    static class Three extends One { public String who() { return "Three>" + super.who(); } }
    static abstract class Half implements Comparable<Half> { abstract int rank(); public int compareTo(Half o) { return Integer.compare(rank(), o.rank()); } }
    static class Whole extends Half { final int r; Whole(int r) { this.r = r; } int rank() { return r; } public String toString() { return "W" + r; } }
    static class Base { String f() { return "Base.f"; } private String p() { return "Base.p"; } String callP() { return p(); } static String s() { return "Base.s"; } String field = "Base.field"; }
    static class Derived extends Base { @Override String f() { return "Derived.f+" + super.f(); } String p() { return "Derived.p"; } static String s() { return "Derived.s"; } String field = "Derived.field"; }
    interface Shape { double area(); default String text() { return getClass().getSimpleName() + String.format(Locale.ROOT, " %.2f", area()); } }
    enum Unit implements Shape { SQUARE { public double area() { return 1; } }, CIRCLE { public double area() { return Math.PI; } @Override public String text() { return "round " + super.text().length(); } } }
    static class Node<T extends Comparable<T>> { T value; Node<T> next; Node(T v, Node<T> n) { value = v; next = n; } T max() { T m = value; for (Node<T> n = next; n != null; n = n.next) if (n.value.compareTo(m) > 0) m = n.value; return m; } }
    static class Covariant implements Supplier<Integer>, Cloneable { public Integer get() { return 5; } @Override public Covariant clone() throws CloneNotSupportedException { return (Covariant) super.clone(); } }
    static String over(Object o) { return "Object"; }
    static String over(String o) { return "String"; }
    static String over(Integer o) { return "Integer"; }
    static String over(int o) { return "int"; }
    static String over(long o) { return "long"; }
    static String over(Object... o) { return "varargs" + o.length; }

    public static void main(String[] args) throws Exception {
        A one = new One(), three = new Three();
        System.out.println(one.who() + " " + one.both() + " " + A.make() + " " + three.who() + " " + new Two().both() + " " + new Two().show());
        List<Half> list = new ArrayList<>(List.of(new Whole(3), new Whole(1), new Whole(2)));
        Collections.sort(list);
        System.out.println(list + " " + Collections.max(list));
        Base b = new Derived();
        System.out.println(b.f() + " " + b.callP() + " " + ((Derived) b).p() + " " + b.field + " " + ((Derived) b).field + " " + Base.s() + " " + Derived.s());
        for (Unit u : Unit.values()) System.out.println(u + " " + u.text() + " " + u.getDeclaringClass().getSimpleName() + " " + (u.getClass() == Unit.class));
        System.out.println(new Node<>("b", new Node<>("d", new Node<>("c", null))).max() + new Node<>(4, new Node<>(9, null)).max());
        Supplier<? extends Number> s = new Covariant();
        Object copy = new Covariant().clone();
        System.out.println(s.get() + " " + (copy instanceof Covariant));
        byte small = 1;
        char c = 'c';
        System.out.println(over("s") + over(5) + over(small) + over(c) + over(5L) + over(2.0) + over((Object) "s") + over(Integer.valueOf(1)) + over() + over(1, 2) + over(new Object[3]));
        Runnable[] runs = new Runnable[3];
        StringBuilder log = new StringBuilder();
        for (int i = 0; i < 3; i++) { int k = i; runs[i] = () -> log.append(k); }
        for (Runnable r : runs) r.run();
        Iterable<Integer> odd = () -> new Iterator<>() { int n = 1; public boolean hasNext() { return n < 8; } public Integer next() { return (n += 2) - 2; } };
        for (int i : odd) log.append(i);
        System.out.println(log);
        try { new Iterator<String>() { public boolean hasNext() { return false; } public String next() { return null; } }.remove(); } catch (UnsupportedOperationException e) { System.out.println("remove " + e.getMessage()); }
        Object[] mixed = {one, b, Unit.CIRCLE, new int[0], null};
        for (Object o : mixed) System.out.print((o instanceof A) + "" + (o instanceof Shape) + (o instanceof Base) + (o instanceof int[]) + " ");
        System.out.println();
    }
}
