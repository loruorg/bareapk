import java.io.*;
import java.util.*;
import java.util.jar.*;
import java.util.zip.*;

/** Compressed data with each setting, and JAR files. */
public class Zips {
    static byte[] deflate(byte[] in, int level, boolean raw, int strategy, int step) { Deflater d = new Deflater(level, raw); d.setStrategy(strategy); ByteArrayOutputStream out = new ByteArrayOutputStream(); byte[] b = new byte[97]; for (int i = 0; i < in.length; i += step) { d.setInput(in, i, Math.min(step, in.length - i)); while (!d.needsInput()) out.write(b, 0, d.deflate(b)); } d.finish(); while (!d.finished()) out.write(b, 0, d.deflate(b)); if (d.getTotalIn() != in.length || d.getTotalOut() != out.size()) throw new IllegalStateException(); d.end(); return out.toByteArray(); }
    static byte[] inflate(byte[] in, boolean raw, int step) throws DataFormatException { Inflater f = new Inflater(raw); ByteArrayOutputStream out = new ByteArrayOutputStream(); byte[] b = new byte[131]; int at = 0; while (!f.finished()) { if (f.needsInput()) { int n = Math.min(step, in.length - at); f.setInput(in, at, n); at += n; if (n == 0 && raw) f.setInput(new byte[1]); } out.write(b, 0, f.inflate(b)); } f.end(); return out.toByteArray(); }

    public static void main(String[] args) throws Exception {
        Random r = new Random(1);
        byte[] text = "the quick brown fox jumps over the lazy dog. ".repeat(400).getBytes(), noise = new byte[20000], mixed = new byte[30000];
        r.nextBytes(noise);
        for (int i = 0; i < mixed.length; i++) mixed[i] = (byte) (i % 100 < 50 ? i / 100 : r.nextInt(4));
        for (byte[] data : new byte[][] {text, noise, mixed, new byte[0], new byte[70000]}) {
            StringBuilder s = new StringBuilder();
            for (int level : new int[] {0, 1, 5, 9, -1}) for (boolean raw : new boolean[] {false, true}) { byte[] c = deflate(data, level, raw, level == 5 ? Deflater.HUFFMAN_ONLY : Deflater.DEFAULT_STRATEGY, 1234); s.append(Arrays.equals(data, inflate(c, raw, 50)) ? 'y' : 'n'); if (level > 5 && data == text) s.append(c.length < 400); }
            CRC32 c = new CRC32(); c.update(data); Adler32 a = new Adler32(); a.update(data, 0, data.length); System.out.println(s + " " + c.getValue() + " " + a.getValue());
        }
        Deflater d = new Deflater(); d.setInput(text); byte[] b = new byte[40000]; int n = d.deflate(b, 0, b.length, Deflater.SYNC_FLUSH); Inflater f = new Inflater(); f.setInput(b, 0, n); byte[] back = new byte[text.length + 10]; System.out.println(f.inflate(back) + " " + f.finished() + f.getRemaining() + " " + (d.getAdler() == f.getAdler())); d.reset(); d.setLevel(0); d.setInput(new byte[] {1, 2, 3}); d.finish(); System.out.println(d.deflate(b) + " " + d.getBytesRead());
        try { inflate(new byte[] {1, 2, 3, 4}, false, 10); } catch (DataFormatException e) { System.out.println("format"); }
        ByteArrayOutputStream two = new ByteArrayOutputStream(); for (String s : new String[] {"first ", "second"}) try (GZIPOutputStream g = new GZIPOutputStream(two)) { g.write(s.getBytes()); } System.out.println(new String(new GZIPInputStream(new ByteArrayInputStream(two.toByteArray())).readAllBytes()));
        byte[] broken = two.toByteArray(); broken[12] ^= 1; try { new GZIPInputStream(new ByteArrayInputStream(broken)).readAllBytes(); System.out.println("read"); } catch (IOException e) { System.out.println("broken"); }
        Manifest m = new Manifest(); m.getMainAttributes().put(Attributes.Name.MANIFEST_VERSION, "1.0"); m.getMainAttributes().put(Attributes.Name.MAIN_CLASS, "Main"); m.getMainAttributes().putValue("X-Long", "v".repeat(100)); Attributes own = new Attributes(); own.putValue("K", "1"); m.getEntries().put("a/b.txt", own);
        ByteArrayOutputStream jar = new ByteArrayOutputStream(); try (JarOutputStream j = new JarOutputStream(jar, m)) { JarEntry e = new JarEntry("a/b.txt"); e.setComment("note"); e.setExtra(new byte[] {1, 2, 2, 0, 9, 9}); e.setTime(1_700_000_000_000L); j.putNextEntry(e); j.write(text); j.closeEntry(); JarEntry second = new JarEntry("\u00fc.bin"); second.setTime(1_600_000_000_000L); j.putNextEntry(second); j.write(noise); }
        try (JarInputStream j = new JarInputStream(new ByteArrayInputStream(jar.toByteArray()))) { System.out.println(j.getManifest().getMainAttributes().getValue("Main-Class") + " " + j.getManifest().getMainAttributes().getValue("x-long").length() + j.getManifest().getAttributes("a/b.txt").getValue("k")); for (JarEntry e; (e = j.getNextJarEntry()) != null; ) System.out.println(e.getName() + " " + j.readAllBytes().length + " " + e.getTime() / 100000); }
        File file = File.createTempFile("zips", ".jar"); try (FileOutputStream o = new FileOutputStream(file)) { o.write(jar.toByteArray()); } try (JarFile j = new JarFile(file)) { JarEntry e = j.getJarEntry("a/b.txt"); System.out.println(j.size() + " " + e.getSize() + " " + e.getComment() + " " + (e.getCompressedSize() < 400) + " " + e.getCrc() + " " + e.getMethod() + e.getAttributes().getValue("K") + " " + Arrays.equals(j.getInputStream(j.getEntry("\u00fc.bin")).readAllBytes(), noise) + " " + j.stream().map(ZipEntry::getName).sorted().toList()); } try (RandomAccessFile x = new RandomAccessFile(file, "rw")) { x.setLength(100); } try { new ZipFile(file).close(); } catch (ZipException e) { System.out.println("no zip"); } System.out.println(file.delete());
        CheckedOutputStream co = new CheckedOutputStream(new ByteArrayOutputStream(), new CRC32()); co.write(text); InflaterInputStream ii = new InflaterInputStream(new ByteArrayInputStream(deflate(mixed, 6, false, 0, 999))); DeflaterInputStream di = new DeflaterInputStream(new ByteArrayInputStream(mixed)); System.out.println(co.getChecksum().getValue() + " " + ii.skip(100) + ii.readAllBytes().length + " " + new InflaterInputStream(di).readAllBytes().length);
    }
}
