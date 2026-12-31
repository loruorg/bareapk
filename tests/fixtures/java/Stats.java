import java.io.File;
import java.lang.reflect.Field;
import java.lang.reflect.Method;

/** On Android the answer to `stat` has three objects that a native makes one after the other. Each can lead to a collection. */
public class Stats {
    static final int ROUNDS = 10_000;
    static final long TIME = 1_000_000_000L;
    static Object last;

    static int good(File file) throws Exception {
        Class<?> os;
        try { os = Class.forName("android.system.Os"); } catch (ClassNotFoundException e) { return ROUNDS; }
        Method stat = os.getMethod("stat", String.class);
        Class<?> result = stat.getReturnType();
        Field[] times = {result.getField("st_atim"), result.getField("st_mtim"), result.getField("st_ctim")};
        Field seconds = times[0].getType().getField("tv_sec");
        Object[] kept = new Object[256];
        int good = 0;
        for (int i = 0; i < ROUNDS; i++) {
            kept[i % kept.length] = stat.invoke(null, file.getPath());
            last = new long[] {-1, -1, -1};
            Object old = kept[(i + 1) % kept.length];
            boolean isGood = true;
            for (Field time : times) {
                long is = old == null ? TIME : seconds.getLong(time.get(old));
                isGood &= time == times[1] ? is == TIME : is >= TIME;
            }
            if (isGood) good++;
        }
        return good;
    }

    public static void main(String[] args) throws Exception {
        File file = File.createTempFile("stats", null);
        file.setLastModified(TIME * 1000);
        System.out.println(good(file));
        file.delete();
    }
}
