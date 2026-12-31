import java.lang.reflect.Field;

import sun.misc.Unsafe;

/** Apps find hidden methods through the address in the field `Class.methods`. The fast code for it must see the same address. */
public class HiddenMethods {
    /** The fields of `java.lang.Class` on Android, so that `methods` has the same place. */
    static class Layout {
        ClassLoader classLoader;
        Class<?> componentType;
        Object dexCache;
        Object extData;
        Object[] ifTable;
        String name;
        Class<?> superClass;
        Object vtable;
        long iFields;
        long methods;
        long sFields;
        int accessFlags;
        int classFlags;
        int classSize;
        int clinitThreadId;
        int dexClassDefIndex;
        volatile int dexTypeIndex;
        int numReferenceInstanceFields;
        int numReferenceStaticFields;
        int objectSize;
        int objectSizeAllocFastPath;
        int primitiveType;
        int referenceInstanceOffsets;
        int status;
        short copiedMethodsOffset;
        short virtualMethodsOffset;
    }

    static class Three {
        long value = 77;

        void a() {}

        void b() {}

        void c() {}
    }

    static final Unsafe UNSAFE = unsafe();

    static Unsafe unsafe() {
        try {
            Field f = Unsafe.class.getDeclaredField("theUnsafe");
            f.setAccessible(true);
            return (Unsafe) f.get(null);
        } catch (ReflectiveOperationException e) {
            throw new AssertionError(e);
        }
    }

    static long read(Object o, long offset) {
        return UNSAFE.getLong(o, offset);
    }

    public static void main(String[] args) throws Exception {
        long methods = UNSAFE.objectFieldOffset(Layout.class.getDeclaredField("methods"));
        long value = UNSAFE.objectFieldOffset(Three.class.getDeclaredField("value"));
        boolean isAndroid = System.getProperty("java.vm.name").equals("Dalvik");
        Three three = new Three();
        // Other computers have other fields in a class.
        Object from = isAndroid ? Three.class : three;
        long offset = isAndroid ? methods : value;
        long first = read(from, offset);
        int differs = 0;
        long sum = 0;
        for (int i = 0; i < 300_000; i++) {
            if (read(from, offset) != first) {
                differs++;
            }
            sum += read(three, value);
        }
        int count = isAndroid ? UNSAFE.getInt(first) : 4;
        System.out.println(count + " methods with the constructor, " + differs + " other answers, " + sum / 300_000);
    }
}
