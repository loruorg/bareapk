import java.lang.reflect.*;
import java.util.*;
import java.util.stream.*;

/** Types with their generics, modifiers, enclosing classes, and access by reflection. */
public class ReflectMore {
    static class Gen<T extends Number & Comparable<T>, U> extends ArrayList<Map<String, ? super T>> implements Comparable<Gen<T, U>> { public T field; public List<? extends U>[] arr; public <X extends Exception> Map<X, T[]> m(Set<? super X> s, U... u) throws X, java.io.IOException { return null; } public int compareTo(Gen<T, U> o) { return 0; } protected transient volatile int tv; private static final long SF = 3; }
    static class Fields { public byte b = 1; public short s = 2; public char c = 'c'; public int i = 4; public long l = 5; public float f = 6; public double d = 7; public boolean z = true; public Object o = "o"; private String hidden = "h"; static int st = 9; public final int fin = 10; }
    static class Ctor { final String how; Ctor() { how = "none"; } private Ctor(int a, String... b) { how = a + Arrays.toString(b); } Ctor(Object o) { throw new IllegalStateException("made"); } class Inner { String who() { return "inner of " + how; } } }
    static abstract class Abs { abstract void f(); }
    interface Top { int K = 1; void a(); default void b() { } static void c() { } }
    static String mods(int m) { return Modifier.toString(m); }
    static Object anon() { class Local { } return new Object() { Object l = new Local(); }; }

    public static void main(String[] args) throws Exception {
        inherited();
        closed();
        System.out.println(Gen.class.getGenericSuperclass() + " | " + Arrays.toString(Gen.class.getGenericInterfaces()) + " | " + Arrays.toString(Gen.class.getTypeParameters()) + " | " + Arrays.toString(Gen.class.getTypeParameters()[0].getBounds()));
        System.out.println(Gen.class.getField("field").getGenericType() + " " + Gen.class.getField("field").getType() + " " + Gen.class.getField("arr").getGenericType());
        Method m = Arrays.stream(Gen.class.getMethods()).filter(x -> x.getName().equals("m")).findFirst().get(); System.out.println(m.getGenericReturnType() + " " + Arrays.toString(m.getGenericParameterTypes()) + " " + Arrays.toString(m.getGenericExceptionTypes()) + " " + Arrays.toString(m.getExceptionTypes()) + " " + m.isVarArgs() + " " + m.getParameterCount() + " " + m.getTypeParameters()[0].getGenericDeclaration().equals(m));
        ParameterizedType pt = (ParameterizedType) Gen.class.getGenericSuperclass(); System.out.println(pt.getRawType() + " " + pt.getOwnerType() + " " + ((WildcardType) ((ParameterizedType) pt.getActualTypeArguments()[0]).getActualTypeArguments()[1]).getLowerBounds()[0]);
        System.out.println(Arrays.stream(Gen.class.getDeclaredMethods()).filter(x -> x.getName().equals("compareTo")).map(x -> x.isBridge() + "" + x.isSynthetic() + x.getParameterTypes()[0].getSimpleName()).sorted().collect(Collectors.toList()) + " " + mods(Gen.class.getDeclaredField("tv").getModifiers()) + "|" + mods(Gen.class.getDeclaredField("SF").getModifiers()) + "|" + mods(Abs.class.getModifiers()) + "|" + mods(Top.class.getMethod("b").getModifiers()) + "|" + mods(Top.class.getMethod("c").getModifiers()));
        Fields o = new Fields(); StringBuilder s = new StringBuilder(); for (Field f : Arrays.stream(Fields.class.getFields()).sorted(Comparator.comparing(Field::getName)).collect(Collectors.toList())) { s.append(f.getName()).append('=').append(f.get(o)).append(' '); } System.out.println(s);
        Field i = Fields.class.getField("i"), l = Fields.class.getField("l"), d = Fields.class.getField("d"); i.setInt(o, 40); l.setInt(o, 50); d.setLong(o, 60); i.set(o, (byte) 41); System.out.println(o.i + " " + l.getLong(o) + d.getDouble(o) + i.getLong(o) + " " + i.getDouble(o));
        for (Runnable r : new Runnable[] {() -> set(i, o, 5L), () -> set(i, o, "x"), () -> set(i, "wrong", 1), () -> set(i, null, 1), () -> set(l, o, null)}) try { r.run(); System.out.print("ok "); } catch (RuntimeException e) { System.out.print(e.getClass().getSimpleName() + " "); } System.out.println();
        Field h = Fields.class.getDeclaredField("hidden"); h.setAccessible(true); h.set(o, "seen"); Field st = Fields.class.getDeclaredField("st"); st.set(null, 90); Field fin = Fields.class.getField("fin"); fin.setAccessible(true); fin.setInt(o, 11); System.out.println(h.get(o) + " " + Fields.st + " " + fin.getInt(o)); try { Fields.class.getField("hidden"); } catch (NoSuchFieldException e) { System.out.println("no field"); }
        Constructor<Ctor> c = Ctor.class.getDeclaredConstructor(int.class, String[].class); c.setAccessible(true); System.out.println(c.newInstance(3, new String[] {"a", "b"}).how + " " + mods(c.getModifiers()) + " " + Ctor.class.getDeclaredConstructors().length); try { Ctor.class.getDeclaredConstructor(Object.class).newInstance("x"); } catch (InvocationTargetException e) { System.out.println(e.getCause().getMessage()); } try { Abs.class.getDeclaredConstructor().newInstance(); } catch (InstantiationException e) { System.out.println("abstract"); } Constructor<?> in = Class.forName("ReflectMore$Ctor$Inner").getDeclaredConstructors()[0]; Object inner = in.newInstance(new Ctor()); Method who = inner.getClass().getDeclaredMethod("who"); who.setAccessible(true); System.out.println(who.invoke(inner) + " " + in.getParameterTypes().length);
        Method over = String.class.getMethod("valueOf", int.class); System.out.println(over.invoke(null, 5) + " " + String.class.getMethod("substring", int.class).invoke("hello", (short) 2) + " " + over.getReturnType() + over.getDeclaringClass()); try { over.invoke(null, "no"); } catch (IllegalArgumentException e) { System.out.println("argument"); } try { over.invoke(null); } catch (IllegalArgumentException e) { System.out.println("count"); } try { String.class.getMethod("length").invoke(5); } catch (IllegalArgumentException e) { System.out.println("receiver"); } try { String.class.getMethod("charAt", int.class).invoke("a", 9); } catch (InvocationTargetException e) { System.out.println(e.getCause() instanceof IndexOutOfBoundsException); }
        Object arr = Array.newInstance(int.class, 3); Array.setInt(arr, 1, 7); Array.set(arr, 2, (byte) 8); System.out.println(Array.getLong(arr, 1) + " " + Array.get(arr, 2) + Array.getLength(arr) + " " + Array.newInstance(String.class, 2, 3).getClass().getSimpleName() + " " + arr.getClass().getComponentType() + int[][].class.getName() + " " + int.class.getName() + Integer.TYPE + void.class + " " + Class.forName("java.util.Map$Entry").getSimpleName() + Map.Entry.class.getCanonicalName()); try { Array.setInt(new String[1], 0, 1); } catch (IllegalArgumentException e) { System.out.println("element"); }
        Class<?> a = anon().getClass(), lo = a.getDeclaredField("l").get(anon()).getClass(); System.out.println(a.isAnonymousClass() + "[" + a.getSimpleName() + "] " + lo.isLocalClass() + lo.getSimpleName() + " " + a.getEnclosingMethod().getName() + " " + a.getEnclosingClass().getSimpleName() + " " + Gen.class.isMemberClass() + Gen.class.getDeclaringClass().getSimpleName() + " " + a.getCanonicalName() + " " + Arrays.stream(ReflectMore.class.getDeclaredClasses()).map(Class::getSimpleName).sorted().collect(Collectors.toList())); System.out.println(Number.class.isAssignableFrom(Integer.class) + "" + Integer.class.isInstance(5) + Integer.class.cast(5) + Thread.State.class.isEnum() + Thread.State.class.getEnumConstants().length + List.class.isInterface() + int[].class.isArray() + int.class.isPrimitive() + " " + ArrayList.class.getPackage().getName() + " " + String.class.getSuperclass() + Runnable.class.getSuperclass() + int.class.getSuperclass() + int[].class.getSuperclass() + " " + ReflectMore.class.desiredAssertionStatus() + " " + m.equals(Arrays.stream(Gen.class.getMethods()).filter(x -> x.getName().equals("m")).findFirst().get()) + " " + Fields.class.getMethods().length + " " + Gen.class.asSubclass(List.class).getSimpleName());
    }
    interface Work { Object run() throws Exception; }
    static String outcome(Work w) { try { return String.valueOf(w.run() != null); } catch (Exception e) { return e.getClass().getSimpleName(); } }

    /** Private members of a class of the same package stay closed until somebody opens the object that stands for them. */
    static void closed() throws Exception {
        Constructor<Locked> open = Locked.class.getDeclaredConstructor(); open.setAccessible(true); Locked l = open.newInstance();
        System.out.println(outcome(() -> Locked.class.newInstance()) + " " + outcome(() -> Locked.class.getDeclaredConstructor().newInstance()) + " " + outcome(() -> Locked.class.getDeclaredField("f").get(l)) + " " + outcome(() -> Locked.class.getDeclaredField("s").getInt(null)) + " " + outcome(() -> Locked.class.getDeclaredMethod("m").invoke(l)) + " " + outcome(() -> Locked.class.getDeclaredMethod("t").invoke(null)) + " " + outcome(() -> Locked.Open.class.newInstance()) + " " + outcome(() -> Locked.Open.class.getDeclaredConstructor().newInstance()));
    }

    interface Base { int COUNT = 5; void work(); default String say() { return "base"; } }
    interface Middle extends Base { @Override default String say() { return "middle"; } }
    static abstract class Partly implements Middle { }
    static class Whole extends Partly { @Override public void work() { } }

    /** Members that a class has only from its interfaces. */
    static void inherited() throws Exception {
        for (Class<?> c : new Class<?>[] {Middle.class, Partly.class, Whole.class}) {
            Method say = c.getMethod("say"), work = c.getMethod("work");
            System.out.println(c.getSimpleName() + " " + say.getDeclaringClass().getSimpleName() + say.isDefault() + " " + say.toGenericString() + " | "
                    + work.getDeclaringClass().getSimpleName() + work.isDefault() + " | " + c.getField("COUNT").getInt(null) + " " + c.getFields().length);
            System.out.println(Arrays.stream(c.getMethods()).filter(m -> m.getDeclaringClass() != Object.class).map(Method::getName).sorted().collect(Collectors.toList()));
        }
        System.out.println(Whole.class.getMethod("say").invoke(new Whole()) + " " + new Object() { }.getClass().getDeclaringClass());
    }

    static void set(Field f, Object o, Object v) { try { f.set(o, v); } catch (IllegalAccessException e) { throw new IllegalStateException(e); } }
}

class Locked {
    private int f = 3; private static int s = 4;
    private Locked() { }
    private Object m() { return this; }
    private static Object t() { return s; }
    static class Open { }
}
