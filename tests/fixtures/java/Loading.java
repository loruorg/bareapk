import java.io.*;
import java.lang.reflect.*;
import java.nio.ByteBuffer;
import java.util.*;
import java.util.concurrent.*;

/** When classes start, what happens if they fail, and class loaders that load a class twice. */
public class Loading {
    static final StringBuilder LOG = new StringBuilder();
    static class Parent { static { LOG.append("P"); } static final int CONST = 5; static int plain = 6; static void touch() { } }
    static class Child extends Parent { static { LOG.append("C"); } static int own = 7; }
    interface Quiet { int X = log("Q"); default void d() { } }
    static class UsesQuiet implements Quiet { static { LOG.append("U"); } }
    static int log(String s) { LOG.append(s); return 1; }
    static class Fails { static int v = 1 / Integer.parseInt("0"); static void f() { } }
    static class CycleA { static int a = CycleB.b + 1; }
    static class CycleB { static int b = CycleA.a + 1; }
    static class Slow { static int count; static { try { Thread.sleep(20); } catch (InterruptedException e) { } count++; } static int get() { return count; } }
    public static class Plugin implements Comparable<Object> { static int made; public Plugin() { made++; } public int compareTo(Object o) { return made; } @Override public String toString() { return "plugin"; } }

    /** Makes a loader that has its own copy of the classes of this program. */
    static ClassLoader copy() throws Exception {
        try {
            Class<?> memory = Class.forName("dalvik.system.InMemoryDexClassLoader");
            byte[] dex = new FileInputStream(System.getProperty("java.class.path").split(":")[0]).readAllBytes();
            return (ClassLoader) memory.getConstructor(ByteBuffer.class, ClassLoader.class).newInstance(ByteBuffer.wrap(dex), Object.class.getClassLoader());
        } catch (ClassNotFoundException e) {
            return new ClassLoader(null) {
                @Override protected Class<?> findClass(String name) throws ClassNotFoundException {
                    try (InputStream in = Loading.class.getResourceAsStream(name + ".class")) {
                        if (in == null) throw new ClassNotFoundException(name);
                        byte[] b = in.readAllBytes();
                        return defineClass(name, b, 0, b.length);
                    } catch (IOException x) {
                        throw new ClassNotFoundException(name, x);
                    }
                }
            };
        }
    }

    public static class User { public static Class<?> plugin() { return Plugin.class; } }

    /** Makes a loader of the platform that has the classes of this program too, but asks its parent first. */
    static ClassLoader below(ClassLoader parent) throws Exception {
        String path = System.getProperty("java.class.path").split(":")[0];
        try {
            return (ClassLoader) Class.forName("dalvik.system.PathClassLoader").getConstructor(String.class, ClassLoader.class).newInstance(path, parent);
        } catch (ClassNotFoundException e) {
            return new java.net.URLClassLoader(new java.net.URL[] {new File(path).toURI().toURL()}, parent);
        }
    }

    public static void main(String[] args) throws Exception {
        int c = Parent.CONST;
        Child[] none = new Child[1];
        Class<?> k = Child.class;
        LOG.append("|").append(Child.plain).append("|").append(new Child().hashCode() == 0 ? "" : "").append(Child.own).append("|");
        new UsesQuiet();
        LOG.append("|").append(Quiet.X);
        System.out.println(LOG + " " + c + none.length + k.getSimpleName());
        for (int i = 0; i < 2; i++) try { Fails.f(); } catch (Throwable e) { System.out.println(e.getClass().getSimpleName() + " " + (e.getCause() instanceof ArithmeticException)); }
        System.out.println(CycleB.b + " " + CycleA.a);
        ExecutorService pool = Executors.newFixedThreadPool(6);
        List<Future<Integer>> all = new ArrayList<>();
        for (int i = 0; i < 6; i++) all.add(pool.submit(Slow::get));
        int sum = 0;
        for (Future<Integer> f : all) sum += f.get();
        pool.shutdown();
        System.out.println(sum);
        System.out.println(Class.forName("Loading$Plugin", false, Loading.class.getClassLoader()) == Plugin.class);
        for (String bad : new String[] {"No.Such", "[LNo;", "int", "java/lang/String", ""}) try { Class.forName(bad); System.out.println("found"); } catch (ClassNotFoundException e) { System.out.print("none "); }
        System.out.println(Class.forName("[I").getSimpleName() + Class.forName("[[Ljava.lang.String;").getSimpleName());
        ClassLoader one = copy(), two = copy();
        Class<?> a = one.loadClass("Loading$Plugin"), b = two.loadClass("Loading$Plugin");
        System.out.println((a != b) + " " + (a != Plugin.class) + " " + a.getName().equals(b.getName()) + " " + (a.getClassLoader() == one) + " " + (one.loadClass("Loading$Plugin") == a) + " " + (one.loadClass("java.lang.String") == String.class));
        Object x = a.getConstructor().newInstance();
        a.getConstructor().newInstance();
        @SuppressWarnings("unchecked") Comparable<Object> y = (Comparable<Object>) x;
        System.out.println(x + " " + y.compareTo(null) + " " + Plugin.made + " " + (x instanceof Plugin) + " " + b.isInstance(x));
        try { Object o = x; Plugin p = (Plugin) o; System.out.println(p); } catch (ClassCastException e) { System.out.println("another class"); }
        Field made = b.getDeclaredField("made");
        made.setAccessible(true);
        System.out.println(made.getInt(null));
        try { one.loadClass("Nothing"); } catch (ClassNotFoundException e) { System.out.println("not there"); }
        System.out.println(Thread.currentThread().getContextClassLoader() == Loading.class.getClassLoader());
        System.out.println(Loading.class.getResource("/no-such-file") + " " + (String.class.getClassLoader() == null || !(String.class.getClassLoader() == Loading.class.getClassLoader())));
        Class<?> user = below(new ClassLoader(Loading.class.getClassLoader()) {
            @Override protected Class<?> loadClass(String name, boolean resolve) throws ClassNotFoundException {
                if (name.equals("Loading$User")) throw new ClassNotFoundException(name);
                return super.loadClass(name, resolve);
            }
        }).loadClass("Loading$User");
        System.out.println((user != User.class) + " " + (user.getMethod("plugin").invoke(null) == Plugin.class));
    }
}
