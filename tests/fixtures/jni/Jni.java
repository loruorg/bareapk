import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;

/** Everything that JNI can do, from both sides. The JVM of a computer prints the same with `jni.c` built for it. */
public class Jni extends JniBase implements Runnable {
    static native String join(boolean z, byte b, char c, short s, int i, long j, float f, double d, String l);
    static native double many(
            int a, long b, int c, long d, int e, long f, int g, long h, int i, long j,
            float k, double l, float m, double n, float o, double p, float q, double r, float s, double t);
    static native boolean flip(boolean v);
    static native byte next(byte v);
    static native char next(char v);
    static native short next(short v);
    static native int next(int v);
    static native long next(long v);
    static native float next(float v);
    static native double next(double v);
    static native Object same(Object v);

    native String fields();
    native String calls(int form);
    native String objects();
    static native String exceptions(Runnable r);
    static native void raise(String text) throws java.io.IOException;
    static native String arrays(int[] ints, byte[] bytes, double[] doubles, Object[] objects);
    static native String strings(String s);
    static native String references(Object o);
    static native String threads(Jni target, int count);
    static native String buffers(ByteBuffer direct, ByteBuffer heap);
    static native String reflection(Method m, Field f, Object target);
    static native int locked(Object lock, int[] counter, int rounds);
    static native int registered(int v);
    static native int install();
    static native int depth(int n);
    static native int nothing(int v);
    static native long callBack(int rounds);
    static native int known(int n, Runnable r);
    static native int stop(int n);
    static native int go(int n);
    static native int arrive(int count);
    @dalvik.annotation.optimization.CriticalNative
    static native double alone(int a, long b, float c, double d);

    boolean z = true;
    byte b = -5;
    char c = 'x';
    short s = -300;
    int i = 70000;
    long j = -(1L << 40);
    float f = 1.5f;
    double d = -2.25;
    String l = "text";
    static int count = 41;
    static String name = "static";
    static double ratio = 0.5;

    boolean getZ(boolean v) { return !v; }
    byte getB(byte v) { return (byte) (v * 2); }
    char getC(char v) { return (char) (v + 1); }
    short getS(short v) { return (short) -v; }
    int getI(int a, long b, int c, double d, int e, float f, int g, long h, int i, double j, String k) {
        return (int) (a + b + c + d + e + f + g + h + i + j) + k.length();
    }
    long getJ(long v) { return v * 3; }
    float getF(float v, double w) { return (float) (v + w); }
    double getD(double v, float w) { return v * w; }
    String getL(Object a, String b) { return a + "/" + b; }
    void getV(int v) { i = v; }

    static boolean sameZ(boolean v) { return v; }
    static byte sameB(byte v) { return v; }
    static char sameC(char v) { return v; }
    static short sameS(short v) { return v; }
    static int sameI(int v) { return v; }
    static long sameJ(long v) { return v; }
    static float sameF(float v) { return v; }
    static double sameD(double v) { return v; }
    static Object sameL(Object v) { return v; }

    @Override String who() { return "child"; }
    @Override public void run() { throw new IllegalStateException("from run"); }
    static int down(int n) { return n == 0 ? 0 : 1 + depth(n - 1); }

    public static void main(String[] args) throws Exception {
        System.loadLibrary("jnifixture");
        System.out.println(join(true, (byte) -1, 'é', (short) -2, -3, 1L << 33, 0.25f, 1e100, "last"));
        System.out.println(many(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10));
        System.out.println(flip(true) + " " + flip(false) + " " + next((byte) 127) + " " + (int) next('\uffff') + " "
                + next((short) 32767) + " " + next(-2) + " " + next(-2L) + " " + next(1.5f) + " " + next(2.5));
        System.out.println(same("me") + " " + same(null));
        Jni o = new Jni();
        System.out.println(o.fields());
        System.out.println(o.z + " " + o.b + " " + o.c + " " + o.s + " " + o.i + " " + o.j + " " + o.f + " " + o.d
                + " " + o.l + " " + count + " " + name + " " + ratio);
        for (int form = 0; form < 3; form++) {
            System.out.println(o.calls(form));
        }
        System.out.println(o.objects());
        System.out.println(exceptions(o));
        try {
            raise("disk is full");
        } catch (java.io.IOException e) {
            System.out.println("caught " + e.getMessage());
        }
        int[] ints = {5, 4, 3, 2, 1};
        byte[] bytes = "hello".getBytes();
        double[] doubles = {0.5, 1.5};
        Object[] objects = {"a", null, "c"};
        System.out.println(arrays(ints, bytes, doubles, objects));
        System.out.println(ints[0] + " " + ints[4] + " " + new String(bytes) + " " + doubles[1] + " " + objects[1]);
        System.out.println(strings("ascii"));
        System.out.println(strings("größer \u20ac"));
        System.out.println(strings(""));
        System.out.println(references(new Object()));
        System.out.println(threads(o, 8));
        ByteBuffer direct = ByteBuffer.allocateDirect(64).order(ByteOrder.nativeOrder());
        System.out.println(buffers(direct, ByteBuffer.allocate(8)) + " " + direct.getInt(0));
        System.out.println(reflection(Jni.class.getDeclaredMethod("sameI", int.class),
                Jni.class.getDeclaredField("i"), o));
        int[] counter = {0};
        Object lock = new Object();
        Thread[] all = new Thread[4];
        for (int i = 0; i < all.length; i++) {
            all[i] = new Thread(() -> locked(lock, counter, 500));
            all[i].start();
        }
        for (Thread t : all) {
            t.join();
        }
        System.out.println(counter[0]);
        try {
            registered(1);
        } catch (UnsatisfiedLinkError e) {
            System.out.println("not registered yet");
        }
        System.out.println(install() + " " + registered(20));
        System.out.println(depth(50));
        System.out.println(callBack(1000));
        // Only Android calls it without the environment and the class.
        System.out.println(alone(3, 1L << 33, 0.5f, -2.25));
        signals();
        if (args.length > 0) {
            speed(Integer.parseInt(args[0]));
        }
    }

    /** The handler of a signal runs on a thread that waits in Java, below native code and without any. */
    static void signals() throws InterruptedException {
        for (int turn = 0; turn < 20; turn++) {
            int n = turn % 2;
            Object lock = new Object();
            boolean[] waits = {false, true};
            int[] result = {0};
            Runnable rest = () -> {
                synchronized (lock) {
                    waits[0] = true;
                    lock.notifyAll();
                    while (waits[1]) {
                        try {
                            lock.wait();
                        } catch (InterruptedException e) {
                            return;
                        }
                    }
                }
            };
            Thread thread = new Thread(() -> {
                result[0] = known(n, n == 0 ? null : rest);
                if (n == 0) {
                    rest.run();
                }
                arrive(1);
            });
            thread.start();
            synchronized (lock) {
                while (!waits[0]) {
                    lock.wait();
                }
            }
            int stopped = stop(n);
            synchronized (lock) {
                waits[1] = false;
                lock.notifyAll();
            }
            // Its Java code goes on or not, but no native code runs before it may.
            Thread.sleep(5);
            int during = arrive(0) - turn;
            int goes = go(n);
            thread.join();
            if (turn >= 18) {
                System.out.println("stopped " + stopped + " " + during + " " + goes + " " + (arrive(0) - turn) + " "
                        + result[0]);
            } else if (stopped != 2 || during != 0 || goes != 1) {
                System.out.println("turn " + turn + ": " + stopped + " " + during + " " + goes);
            }
        }
    }

    static void speed(int rounds) {
        for (int turn = 0; turn < 3; turn++) {
            long begin = System.nanoTime();
            int v = 0;
            for (int i = 0; i < rounds; i++) {
                v = nothing(v);
            }
            long middle = System.nanoTime();
            callBack(rounds);
            long end = System.nanoTime();
            System.out.println("java to native " + (middle - begin) / rounds + " ns, native to java "
                    + (end - middle) / rounds + " ns");
        }
    }
}

class JniBase {
    String who() { return "parent"; }
    String base = "field of the parent";
}
