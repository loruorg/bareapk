import java.lang.annotation.Annotation;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.util.ArrayList;
import java.util.Enumeration;
import java.util.List;

/**
 * Runs the test classes of an APK with the JUnit that the APK brings. The APK is in the class path.
 *
 * <p>`CoreTests list FILE` prints the names of the classes with tests. `CoreTests run Class...` runs classes and prints a line
 * for each one, after the lines of its failures.
 */
public class CoreTests {
    static final ClassLoader LOADER = CoreTests.class.getClassLoader();

    static Class<?> find(String name) throws ClassNotFoundException {
        return Class.forName(name, false, LOADER);
    }

    static boolean has(Annotation[] all, String... names) {
        for (Annotation a : all) {
            for (String name : names) {
                if (a.annotationType().getName().equals(name)) {
                    return true;
                }
            }
        }
        return false;
    }

    /** The kind of tests of a class: `junit`, `testng`, or null for none. */
    static String kind(Class<?> c) {
        int flags = c.getModifiers();
        if (Modifier.isAbstract(flags) || !Modifier.isPublic(flags) || c.isInterface()) {
            return null;
        }
        if (has(c.getAnnotations(), "org.junit.runner.RunWith")) {
            return "junit";
        }
        if (has(c.getAnnotations(), "org.testng.annotations.Test")) {
            return "testng";
        }
        for (Class<?> up = c.getSuperclass(); up != null; up = up.getSuperclass()) {
            if (up.getName().equals("junit.framework.TestCase")) {
                for (Method m : c.getMethods()) {
                    if (m.getName().startsWith("test") && m.getParameterCount() == 0) {
                        return "junit";
                    }
                }
                return null;
            }
        }
        for (Method m : c.getMethods()) {
            if (has(m.getAnnotations(), "org.junit.Test")) {
                return "junit";
            }
            if (has(m.getAnnotations(), "org.testng.annotations.Test")) {
                return "testng";
            }
        }
        return null;
    }

    static void list(String file) throws Exception {
        Object dex = Class.forName("dalvik.system.DexFile").getConstructor(String.class).newInstance(file);
        Enumeration<?> names = (Enumeration<?>) dex.getClass().getMethod("entries").invoke(dex);
        while (names.hasMoreElements()) {
            String name = (String) names.nextElement();
            // The classes of the libraries inside have no tests of their own.
            if (name.startsWith("androidx.") || name.startsWith("kotlin") || name.startsWith("org.junit.")
                    || name.startsWith("junit.") || name.startsWith("org.testng.") || name.startsWith("org.mockito.")) {
                continue;
            }
            try {
                if (kind(find(name)) != null) {
                    System.out.println(name);
                }
            } catch (Throwable t) {
                System.out.println("unreadable " + name + " " + t);
            }
        }
    }

    static String oneLine(Object text) {
        return String.valueOf(text).replace('\t', ' ').split("\n", 2)[0];
    }

    /** The texts of an error and of each cause behind it, and the places of the last cause. */
    static String[] whole(Throwable error) {
        StringBuilder text = new StringBuilder(oneLine(error));
        Throwable last = error;
        // A cause can have itself behind it.
        for (int i = 0; i < 8 && last.getCause() != null; i++) {
            last = last.getCause();
            text.append(" / ").append(oneLine(last));
        }
        StringBuilder places = new StringBuilder();
        for (StackTraceElement e : last.getStackTrace()) {
            if (places.length() > 600) {
                break;
            }
            places.append(e).append(" < ");
        }
        return new String[] {text.toString(), places.toString()};
    }

    static void run(String name) throws Exception {
        Class<?> c = find(name);
        Class<?> base = find("org.junit.runner.Runner");
        Object runner;
        if ("testng".equals(kind(c))) {
            java.lang.reflect.Constructor<?> make =
                    find("com.android.cts.core.runner.support.TestNgRunner").getDeclaredConstructor(Class.class);
            make.setAccessible(true);
            runner = make.newInstance(c);
        } else {
            Class<?> request = find("org.junit.runner.Request");
            runner = request.getMethod("getRunner").invoke(request.getMethod("aClass", Class.class).invoke(null, c));
        }
        Class<?> core = find("org.junit.runner.JUnitCore");
        Object result = core.getMethod("run", base).invoke(core.getConstructor().newInstance(), runner);
        List<Object> failures = new ArrayList<>((List<?>) result.getClass().getMethod("getFailures").invoke(result));
        for (Object failure : failures) {
            Class<?> f = failure.getClass();
            Throwable why = (Throwable) f.getMethod("getException").invoke(failure);
            String[] whole = whole(why);
            System.out.println("FAIL\t" + oneLine(f.getMethod("getTestHeader").invoke(failure)) + "\t" + whole[0]
                    + "\t" + whole[1]);
        }
        System.out.println("CLASS\t" + name + "\t" + result.getClass().getMethod("getRunCount").invoke(result) + "\t"
                + result.getClass().getMethod("getIgnoreCount").invoke(result) + "\t" + failures.size());
    }

    public static void main(String[] args) throws Exception {
        Thread.currentThread().setContextClassLoader(LOADER);
        if (args[0].equals("list")) {
            list(args[1]);
            return;
        }
        for (int i = 1; i < args.length; i++) {
            run(args[i]);
        }
        // Threads that a test left behind do not hold the process.
        System.exit(0);
    }
}
