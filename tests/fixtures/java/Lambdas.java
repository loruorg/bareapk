import java.util.*;
import java.util.concurrent.Callable;
import java.util.function.*;
import java.util.stream.*;

/** Lambdas, method references of each kind, and functions that make functions. */
public class Lambdas {
    int base = 10;
    int add(int x) { return base + x; }
    static int twice(int x) { return x * 2; }
    Lambdas() { }
    Lambdas(int b) { base = b; }
    @Override public String toString() { return "L" + base; }
    Supplier<Integer> own() { return () -> this.base++; }
    static class Sub extends Lambdas { @Override int add(int x) { return -x; } IntUnaryOperator parent() { return super::add; } }
    @FunctionalInterface interface Three<A, B, C, R> { R go(A a, B b, C c); default Three<A, B, C, String> text() { return (a, b, c) -> "<" + go(a, b, c) + ">"; } }
    static <T> T call(Callable<T> c) { try { return c.call(); } catch (Exception e) { throw new RuntimeException(e.getMessage()); } }
    static IntSupplier counter() { int[] n = {0}; return () -> ++n[0]; }
    static Function<Integer, Function<Integer, Function<Integer, Integer>>> curry() { return a -> b -> c -> a * b + c; }
    static long wide(long a, double b, int c, long d) { return a + (long) b + c + d; }

    public static void main(String[] args) {
        IntUnaryOperator s = Lambdas::twice, b = new Lambdas(100)::add;
        BiFunction<Lambdas, Integer, Integer> u = Lambdas::add;
        Function<Integer, Lambdas> make = Lambdas::new;
        Supplier<Lambdas> plain = Lambdas::new;
        IntFunction<int[]> array = int[]::new;
        System.out.println(s.applyAsInt(4) + " " + b.applyAsInt(5) + " " + u.apply(new Sub(), 6) + " " + new Sub().parent().applyAsInt(7) + " " + make.apply(9) + plain.get() + array.apply(3).length);
        Supplier<Integer> own = new Lambdas(1).own();
        own.get();
        System.out.println(own.get() + " " + curry().apply(3).apply(4).apply(5));
        IntSupplier c1 = counter(), c2 = counter();
        c1.getAsInt(); c1.getAsInt();
        System.out.println(c1.getAsInt() + " " + c2.getAsInt());
        Function<Integer, Integer> inc = x -> x + 1, dbl = x -> x * 2;
        System.out.println(inc.andThen(dbl).apply(5) + " " + inc.compose(dbl).apply(5) + " " + Function.<Integer>identity().apply(8));
        Predicate<String> empty = String::isEmpty;
        System.out.println(empty.negate().and(x -> x.length() < 3).or("long one"::equals).test("long one") + " " + Predicate.not(empty).test("") + " " + BinaryOperator.minBy(Comparator.<Integer>naturalOrder()).apply(3, 2));
        Three<Integer, Long, String, Object> t = (x, y, z) -> x + y + z;
        System.out.println(t.text().go(1, 2L, "z") + " " + call(() -> "called") + " " + call(() -> 5).getClass().getSimpleName());
        try { call(() -> { throw new Exception("checked"); }); } catch (RuntimeException e) { System.out.println(e.getMessage()); }
        long big = 1L << 35; double d = 2.5; int small = 3; byte bt = 4; char ch = 'q'; String str = "s"; boolean flag = true; float fl = 0.5f; short sh = 6;
        LongUnaryOperator many = x -> wide(big, d, small, x) + bt + ch + str.length() + (flag ? 1 : 0) + (long) fl + sh;
        System.out.println(many.applyAsLong(1));
        List<Supplier<String>> list = new ArrayList<>();
        for (String x : List.of("a", "b", "c")) list.add(() -> x + x);
        System.out.println(list.stream().map(Supplier::get).collect(Collectors.joining(",")));
        Runnable r = () -> { class Local { String hi() { return "local " + str; } } Runnable in = () -> System.out.println(new Local().hi() + small); in.run(); };
        r.run();
        Comparator<String> cmp = Comparator.comparing(String::length).thenComparing(Comparator.reverseOrder());
        System.out.println(Stream.of("bb", "a", "ccc", "aa", "c").sorted(cmp).collect(Collectors.toList()) + " " + Stream.of("b", null, "a").sorted(Comparator.nullsFirst(Comparator.naturalOrder())).collect(Collectors.toList()));
        BiConsumer<StringBuilder, Object> app = StringBuilder::append;
        StringBuilder sb = new StringBuilder();
        app.andThen((x, y) -> x.append('/')).accept(sb, 5);
        ObjIntConsumer<StringBuilder> rep = (x, n) -> x.append("z".repeat(n));
        rep.accept(sb, 3);
        System.out.println(sb);
        Function<Object, String> f = Object::toString; ToIntFunction<String> len = String::length; IntPredicate even = x -> (x & 1) == 0; DoubleBinaryOperator pow = Math::pow; BooleanSupplier yes = () -> true; UnaryOperator<String> up = String::toUpperCase; IntBinaryOperator mx = Math::max; ToDoubleBiFunction<Integer, Integer> div = (x, y) -> (double) x / y;
        System.out.println(f.apply(1.5) + len.applyAsInt("four") + even.test(3) + pow.applyAsDouble(2, 10) + yes.getAsBoolean() + up.apply("up") + mx.applyAsInt(3, 9) + div.applyAsDouble(1, 4));
        Object o = (Runnable & java.io.Serializable) () -> { };
        System.out.println((o instanceof java.io.Serializable) + " " + (o instanceof Runnable));
    }
}
