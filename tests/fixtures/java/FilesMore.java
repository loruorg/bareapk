import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.nio.file.attribute.*;
import java.util.*;
import java.util.stream.*;

/** Folders, attributes, links, and the older `File`. */
public class FilesMore {
    static String fails(java.util.concurrent.Callable<?> c) { try { return "" + c.call(); } catch (Exception e) { return e.getClass().getSimpleName(); } }

    public static void main(String[] args) throws Exception {
        Path root = Files.createTempDirectory("more");
        Path deep = Files.createDirectories(root.resolve("a/b/c"));
        for (int i = 0; i < 5; i++) Files.write(root.resolve(i % 2 == 0 ? "f" + i : "a/f" + i), new byte[i * 10]);
        try (Stream<Path> s = Files.walk(root)) { System.out.println(s.map(p -> root.relativize(p).toString()).sorted().collect(Collectors.toList())); }
        try (DirectoryStream<Path> s = Files.newDirectoryStream(root, "f*")) { TreeSet<String> n = new TreeSet<>(); for (Path p : s) n.add(p.getFileName().toString()); System.out.println(n); }
        StringBuilder log = new StringBuilder();
        Files.walkFileTree(root, new SimpleFileVisitor<>() { @Override public FileVisitResult preVisitDirectory(Path d, BasicFileAttributes a) { if (d.endsWith("b")) { log.append("skip "); return FileVisitResult.SKIP_SUBTREE; } return FileVisitResult.CONTINUE; } @Override public FileVisitResult visitFile(Path f, BasicFileAttributes a) { synchronized (log) { log.append(a.size() >= 0 && a.isRegularFile() ? "." : "?"); } return FileVisitResult.CONTINUE; } });
        System.out.println(log.toString().replace("skip ", "").length() + " " + log.toString().contains("skip"));
        Path f = root.resolve("f4");
        BasicFileAttributes a = Files.readAttributes(f, BasicFileAttributes.class);
        Files.setLastModifiedTime(f, FileTime.fromMillis(1_600_000_000_000L));
        Files.setPosixFilePermissions(f, PosixFilePermissions.fromString("rw-r-----"));
        System.out.println(a.size() + " " + a.isDirectory() + a.isSymbolicLink() + " " + Files.getLastModifiedTime(f).toMillis() + " " + PosixFilePermissions.toString(Files.getPosixFilePermissions(f)) + " " + Files.isReadable(f) + Files.isExecutable(f) + Files.isHidden(root.resolve(".x")) + " " + Files.getAttribute(f, "size"));
        Path link = Files.createSymbolicLink(root.resolve("link"), Paths.get("f4"));
        System.out.println(Files.isSymbolicLink(link) + " " + Files.readSymbolicLink(link) + " " + Files.size(link) + " " + Files.isSameFile(link, f) + " " + link.toRealPath().getFileName() + " " + Files.exists(link, LinkOption.NOFOLLOW_LINKS));
        System.out.println(fails(() -> Files.createDirectory(root.resolve("a"))) + " " + fails(() -> { Files.delete(root.resolve("a")); return 1; }) + " " + fails(() -> Files.newInputStream(root.resolve("none"))) + " " + fails(() -> Files.copy(f, root.resolve("f2"))) + " " + fails(() -> Files.write(root.resolve("f2"), new byte[1], StandardOpenOption.CREATE_NEW)));
        Files.move(f, root.resolve("f2"), StandardCopyOption.REPLACE_EXISTING); Files.copy(root.resolve("f2"), root.resolve("copy"), StandardCopyOption.COPY_ATTRIBUTES); System.out.println(Files.size(root.resolve("copy")) + " " + Files.getLastModifiedTime(root.resolve("copy")).toMillis() + " " + Files.notExists(f) + " " + Files.deleteIfExists(f) + Files.deleteIfExists(link));
        try (BufferedWriter w = Files.newBufferedWriter(root.resolve("t"), StandardCharsets.UTF_8)) { w.write("l1\nl\u00fc\n"); w.newLine(); w.append("end"); } System.out.println(Files.readAllLines(root.resolve("t")) + " " + Files.lines(root.resolve("t")).filter(l -> !l.isEmpty()).count()); Files.write(root.resolve("t"), List.of("more"), StandardOpenOption.APPEND); System.out.println(Files.size(root.resolve("t")));
        Path p = Paths.get("/x/./y/../z/w.txt"); System.out.println(p.normalize() + " " + p.getParent() + " " + p.getNameCount() + p.getName(2) + " " + p.subpath(1, 3) + " " + p.startsWith("/x") + p.endsWith("w.txt") + " " + p.resolveSibling("s") + " " + Paths.get("/a/b").relativize(Paths.get("/a/c/d")) + " " + Paths.get("a", "b", "c") + Paths.get("a").isAbsolute() + " " + p.getRoot() + " " + Paths.get("/a").compareTo(Paths.get("/b")) + " " + FileSystems.getDefault().getPathMatcher("glob:**/*.{txt,md}").matches(p) + FileSystems.getDefault().getPathMatcher("regex:.*z.*").matches(p) + " " + p.toUri());
        File d = root.toFile(), n = new File(d, "n"); System.out.println(n.createNewFile() + "" + n.createNewFile() + n.exists() + n.isFile() + n.length() + n.canWrite() + " " + n.renameTo(new File(d, "o")) + n.exists() + " " + Arrays.stream(d.list()).sorted().collect(Collectors.toList()) + " " + d.listFiles(x -> x.isDirectory()).length + " " + new File("a/../b").getPath() + " " + new File("/a/b/../c").getCanonicalPath() + " " + new File("/a//b/").getPath() + " " + new File("x").getParent() + " " + new File(d, "a/none/x").mkdir() + new File(d, "a/none/x").mkdirs() + " " + new File(d, "o").setReadOnly() + new File(d, "o").setLastModified(5000) + new File(d, "o").lastModified() + d.delete() + " " + new File("b").compareTo(new File("a")) + new File("/x/y.z").getName());
        try (RandomAccessFile r = new RandomAccessFile(new File(d, "raf"), "rw")) { r.writeInt(5); r.writeUTF("h\u00e9"); r.seek(100); r.write(9); r.seek(4); System.out.println(r.readUTF() + r.getFilePointer() + " " + r.length() + " " + r.read()); r.setLength(6); r.seek(6); System.out.println(r.read()); try { r.readInt(); } catch (EOFException e) { System.out.println("end"); } r.seek(0); System.out.println(r.readInt()); }
        try (FileOutputStream o = new FileOutputStream(new File(d, "o2")); FileInputStream i = new FileInputStream(new File(d, "o2"))) { o.write(new byte[] {1, 2, 3, 4, 5}); System.out.println(i.available() + " " + i.skip(2) + i.read() + i.getChannel().position()); o.getFD().sync(); } try (Stream<Path> s = Files.walk(root)) { s.sorted(Comparator.reverseOrder()).forEach(x -> x.toFile().delete()); } System.out.println(Files.exists(root) + " " + Files.probeContentType(Paths.get("a.unknownext")));
    }

}
