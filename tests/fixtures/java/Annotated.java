import java.lang.annotation.*;
import java.lang.reflect.*;
import java.util.*;

/** Annotations of each kind, and proxies. */
public class Annotated {
    enum Level { LOW, HIGH }
    @Retention(RetentionPolicy.RUNTIME) @interface Tag { String value() default "none"; int[] nums() default {1, 2}; Class<?> type() default Object.class; Level level() default Level.LOW; Sub sub() default @Sub(3); double d() default 1.5; char c() default 'x'; long l() default 1L << 40; String[] names() default {}; boolean on() default true; byte b() default 1; }
    @Retention(RetentionPolicy.RUNTIME) @interface Sub { int value(); }
    @Retention(RetentionPolicy.RUNTIME) @Inherited @interface Passed { }
    @Retention(RetentionPolicy.RUNTIME) @Repeatable(Many.class) @interface One { int value(); }
    @Retention(RetentionPolicy.RUNTIME) @interface Many { One[] value(); }
    @Retention(RetentionPolicy.CLASS) @interface Gone { }
    @Tag(value = "class", nums = {}, level = Level.HIGH) @Passed @One(1) @One(2) @Gone static class Base { @Tag(type = String.class) @Deprecated public int field; @Tag(names = {"a", "b"}) public void m(@Sub(7) int a, String b, @Sub(8) @Passed long c) { } @One(5) public Base() { } }
    static class Derived extends Base { @Override public void m(int a, String b, long c) { } }

    interface Shape { int area(int w, int h); default String name() { return "shape"; } void fail() throws java.io.IOException; long wide(double d, long l, byte b); boolean equals(Object o); }

    public static void main(String[] args) throws Exception {
        Tag t = Base.class.getAnnotation(Tag.class);
        System.out.println(t.value() + t.nums().length + t.type() + t.level() + t.sub().value() + t.d() + t.c() + t.l() + t.names().length + t.on() + t.b() + " " + t.annotationType().getSimpleName());
        Tag f = Base.class.getField("field").getAnnotation(Tag.class);
        System.out.println(f.value() + Arrays.toString(f.nums()) + f.type().getSimpleName() + " " + Base.class.getField("field").isAnnotationPresent(Deprecated.class) + Base.class.getField("field").getAnnotations().length);
        System.out.println(t.equals(Base.class.getAnnotation(Tag.class)) + " " + t.equals(f) + " " + (t.hashCode() == Base.class.getAnnotation(Tag.class).hashCode()) + " " + (t.nums() != t.nums()));
        System.out.println(Derived.class.isAnnotationPresent(Passed.class) + " " + Derived.class.isAnnotationPresent(Tag.class) + " " + Derived.class.getDeclaredAnnotations().length + " " + Base.class.getAnnotation(Gone.class));
        System.out.println(Base.class.getAnnotationsByType(One.class).length + " " + Base.class.getAnnotation(Many.class).value()[1].value() + " " + Base.class.getAnnotation(One.class) + " " + Base.class.getConstructor().getAnnotationsByType(One.class)[0].value());
        Method m = Base.class.getMethod("m", int.class, String.class, long.class);
        Annotation[][] p = m.getParameterAnnotations();
        System.out.println(p.length + " " + p[0].length + p[1].length + p[2].length + " " + ((Sub) (p[2][0] instanceof Sub ? p[2][0] : p[2][1])).value() + " " + Arrays.toString(m.getAnnotation(Tag.class).names()) + " " + Derived.class.getMethod("m", int.class, String.class, long.class).getAnnotations().length);
        System.out.println(Tag.class.getMethod("nums").getDefaultValue().getClass().getSimpleName() + " " + Sub.class.getMethod("value").getDefaultValue() + " " + Tag.class.isAnnotation() + Tag.class.isInterface());

        List<String> calls = new ArrayList<>();
        InvocationHandler h = (proxy, method, a) -> {
            calls.add(method.getName() + (a == null ? "" : Arrays.toString(a).replace(proxy.toString().equals("") ? "\0" : "\0", "")));
            switch (method.getName()) {
                case "area": return (int) a[0] * (int) a[1];
                case "fail": throw new java.io.IOException("planned");
                case "wide": return (long) (double) a[0] + (long) a[1] + (byte) a[2];
                case "toString": return "proxy!";
                case "hashCode": return 42;
                case "equals": return proxy == a[0];
                case "name": return null;
                default: throw new Exception("checked");
            }
        };
        Shape s = (Shape) Proxy.newProxyInstance(Annotated.class.getClassLoader(), new Class<?>[] {Shape.class, Runnable.class}, h);
        calls.clear();
        System.out.println(s.area(6, 7) + " " + s.wide(2.9, 1L << 33, (byte) -1) + " " + s.name() + " " + s + " " + s.hashCode() + " " + s.equals(s) + s.equals("x"));
        try { s.fail(); } catch (java.io.IOException e) { System.out.println(e.getMessage()); }
        try { ((Runnable) s).run(); } catch (UndeclaredThrowableException e) { System.out.println(e.getCause().getMessage()); }
        System.out.println(Proxy.isProxyClass(s.getClass()) + " " + (Proxy.getInvocationHandler(s) == h) + " " + Modifier.isFinal(s.getClass().getModifiers()) + " " + (s.getClass() == Proxy.newProxyInstance(Annotated.class.getClassLoader(), new Class<?>[] {Shape.class, Runnable.class}, h).getClass()));
        Shape bad = (Shape) Proxy.newProxyInstance(Annotated.class.getClassLoader(), new Class<?>[] {Shape.class}, (x, y, z) -> y.getReturnType() == int.class ? "text" : null);
        try { bad.area(1, 1); } catch (ClassCastException e) { System.out.println("wrong type"); }
        try { bad.wide(1, 1, (byte) 1); } catch (NullPointerException e) { System.out.println("null"); }
    }
}
