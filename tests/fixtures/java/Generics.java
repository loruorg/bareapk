import java.util.*;
import java.util.function.*;

/** Generic code, what is left of it at run time, and order of initialization. */
public class Generics {
    static class Box<T> { T v; Box(T v) { this.v = v; } <R> Box<R> map(Function<? super T, ? extends R> f) { return new Box<>(f.apply(v)); } static <A, B> Box<Map.Entry<A, B>> both(Box<A> a, Box<B> b) { return new Box<>(Map.entry(a.v, b.v)); } @Override public String toString() { return "Box(" + v + ")"; } }
    interface Visitor<R> { R num(int n); R add(Node a, Node b); }
    interface Node { <R> R accept(Visitor<R> v); static Node num(int n) { return new Node() { public <R> R accept(Visitor<R> v) { return v.num(n); } }; } static Node add(Node a, Node b) { return new Node() { public <R> R accept(Visitor<R> v) { return v.add(a, b); } }; } }
    static abstract class Shape<S extends Shape<S>> { int x; abstract S self(); S at(int x) { this.x = x; return self(); } }
    static class Circle extends Shape<Circle> { int r; Circle self() { return this; } Circle r(int r) { this.r = r; return this; } }
    static double sum(Collection<? extends Number> c) { double s = 0; for (Number n : c) s += n.doubleValue(); return s; }
    static void fill(List<? super Integer> l) { for (int i = 0; i < 3; i++) l.add(i); }
    static <T extends Comparable<? super T>> T max(Iterable<? extends T> it) { T m = null; for (T t : it) if (m == null || t.compareTo(m) > 0) m = t; return m; }
    @SafeVarargs static <T> List<T> list(T... t) { return new ArrayList<>(Arrays.asList(t)); }
    static <T> T[] grow(T[] a) { return Arrays.copyOf(a, a.length + 1); }
    static final StringBuilder LOG = new StringBuilder();
    static int log(String s) { LOG.append(s).append(' '); return LOG.length(); }
    static class Base { static { log("Bs"); } int a = log("Ba"); { log("Bi"); } Base() { log("Bc"); hook(); } void hook() { log("Bh"); } }
    static class Kid extends Base { static { log("Ks"); } int b = log("Kb"); String s = "set"; { log("Ki"); } Kid() { super(); log("Kc"); } Kid(int x) { this(); log("Kx" + x); } @Override void hook() { log("Kh" + s + b); } }
    class Inner { int n = count++; class Deep { int m = n * 10 + count; Generics top() { return Generics.this; } } }
    int count = 5;

    @SuppressWarnings({"unchecked", "rawtypes"})
    public static void main(String[] args) {
        System.out.println(new Box<>(5).map(x -> x + 0.5).map(Object::toString) + " " + Box.both(new Box<>("a"), new Box<>('b')) + " " + sum(List.of(1, 2.5, 3L)) + " " + max(List.of("b", "c", "a")) + max(Set.of(4)) + " " + new Circle().at(3).r(4).x);
        List<Number> nums = new ArrayList<>(); fill(nums); nums.add(1.5); System.out.println(nums + " " + list(1, "x", null).size() + " " + grow(new String[] {"q"}).length + grow(new Integer[0]).getClass().getSimpleName());
        Node e = Node.add(Node.num(2), Node.add(Node.num(3), Node.num(4))); System.out.println(e.accept(new Visitor<Integer>() { public Integer num(int n) { return n; } public Integer add(Node a, Node b) { return a.accept(this) + b.accept(this); } }) + " " + e.<String>accept(new Visitor<>() { public String num(int n) { return "" + n; } public String add(Node a, Node b) { return "(" + a.accept(this) + "+" + b.accept(this) + ")"; } }));
        List raw = new ArrayList<String>(); raw.add(5); List<String> lies = raw; Object fine = lies.get(0); System.out.print(fine + " "); try { String s = lies.get(0); System.out.println(s); } catch (ClassCastException x) { System.out.println("pollution"); } Comparable c = "a"; try { c.compareTo(1); } catch (ClassCastException x) { System.out.println("bridge"); }
        new Kid(9); System.out.println(LOG); LOG.setLength(0); new Kid(); System.out.println(LOG); Generics g = new Generics(); Generics.Inner in = g.new Inner(); Inner.Deep d = in.new Deep(); System.out.println(in.n + " " + d.m + " " + (d.top() == g) + g.count);
        int local = 3; class Counter { int n = local; int up() { return n += g.count; } } Counter k = new Counter(); k.up(); System.out.println(k.up() + " " + new Object() { int twice() { return k.n * 2; } }.twice()); EnumMap<Thread.State, List<? super Integer>> em = new EnumMap<>(Thread.State.class); em.computeIfAbsent(Thread.State.NEW, s -> new ArrayList<>()).add(1); System.out.println(em);
        BiFunction<Integer, Integer, Integer> gcd = new BiFunction<>() { public Integer apply(Integer a, Integer b) { return b == 0 ? a : this.apply(b, a % b); } }; Supplier<Supplier<String>> ss = () -> () -> "nested"; Function<Object, Integer> h = Object::hashCode; Function<String, Integer> narrow = h::apply; System.out.println(gcd.apply(84, 36) + ss.get().get() + narrow.apply("a")); Optional<? extends Number> o = Optional.of(5); Number n = o.get(); System.out.println(n.getClass().getSimpleName() + " " + (Object) (true ? 1 : 2.0) + " " + (Object) (true ? (Object) 1 : 2.0) + " " + (Object) (false ? 'a' : 98) + (char) ('a' + 1) + ('a' + 1));
    }
}
