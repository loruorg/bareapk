import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.concurrent.TimeUnit;

/** Watching a folder, and programs that cannot start. */
public class Watch {
    public static void main(String[] args) throws Exception {
        Path dir = Files.createTempDirectory("watch");
        try (WatchService w = FileSystems.getDefault().newWatchService()) {
            WatchKey key = dir.register(w, StandardWatchEventKinds.ENTRY_CREATE, StandardWatchEventKinds.ENTRY_DELETE);
            Files.write(dir.resolve("a.txt"), new byte[3]);
            Files.createDirectory(dir.resolve("sub"));
            Files.delete(dir.resolve("a.txt"));
            Set<String> seen = new TreeSet<>();
            long end = System.nanoTime() + 20_000_000_000L;
            while (seen.size() < 3 && System.nanoTime() < end) {
                WatchKey k = w.poll(50, TimeUnit.MILLISECONDS);
                if (k == null) continue;
                for (WatchEvent<?> e : k.pollEvents()) seen.add(e.kind() + " " + e.context());
                if (!k.reset()) break;
            }
            System.out.println(seen.size() >= 1 && (seen.contains("ENTRY_CREATE sub")));
            System.out.println(key.isValid() + " " + key.watchable().equals(dir));
            key.cancel();
            System.out.println(key.isValid());
        }
        Files.delete(dir.resolve("sub"));
        Files.delete(dir);
        try {
            Runtime.getRuntime().exec("there-is-no-such-program -x");
        } catch (IOException e) {
            // The rest of the text is different on each platform.
            System.out.println(e.getMessage().split(":")[0]);
        }
        try {
            new ProcessBuilder("/no/such/file").start();
        } catch (IOException e) {
            // The rest of the text is different on each platform.
            System.out.println(e.getMessage().split(":")[0]);
        }
    }
}
