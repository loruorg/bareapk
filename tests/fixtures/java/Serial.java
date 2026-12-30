import java.io.*;
import java.util.*;

/** Java serialization and the streams of `java.io`. */
public class Serial {
    static class Animal { String kind = "none"; Animal() { kind = "made"; } }
    enum Color { RED, GREEN }
    static class Dog extends Animal implements Serializable {
        private static final long serialVersionUID = 5L; String name; transient int temp = 7; int[] nums = {1, 2}; Dog friend; Color color = Color.GREEN; List<Object> list = new ArrayList<>(); double d = 1.25; char c = '\u20ac'; Date when = new Date(1000);
        Dog(String n) { name = n; }
        private void writeObject(ObjectOutputStream o) throws IOException { o.defaultWriteObject(); o.writeInt(99); }
        private void readObject(ObjectInputStream i) throws IOException, ClassNotFoundException { i.defaultReadObject(); temp = i.readInt(); }
    }
    static class Ext implements Externalizable { int v; public Ext() { } Ext(int v) { this.v = v; } public void writeExternal(ObjectOutput o) throws IOException { o.writeInt(v * 2); } public void readExternal(ObjectInput i) throws IOException { v = i.readInt(); } }
    static class Single implements Serializable { static final Single ONE = new Single(); Object readResolve() { return ONE; } }
    record Point(int x, String label) implements Serializable { Point { if (x < 0) throw new IllegalArgumentException(); } }
    static Object copy(Object o) throws Exception { ByteArrayOutputStream b = new ByteArrayOutputStream(); try (ObjectOutputStream s = new ObjectOutputStream(b)) { s.writeObject(o); } size = b.size(); return new ObjectInputStream(new ByteArrayInputStream(b.toByteArray())).readObject(); }
    static int size;

    public static void main(String[] args) throws Exception {
        Dog d = new Dog("rex"); d.friend = d; d.list.add(5); d.list.add(d); d.list.add("s"); d.list.add(new long[] {3}); d.kind = "changed"; Dog e = (Dog) copy(d);
        System.out.println(e.name + e.temp + Arrays.toString(e.nums) + (e.friend == e) + e.color + e.list.size() + (e.list.get(1) == e) + e.d + e.c + e.when.getTime() + e.kind + size);
        System.out.println(((Ext) copy(new Ext(21))).v + " " + (copy(new Single()) == Single.ONE) + copy(new Point(3, "p")) + copy(Map.of("k", List.of(1, 2))) + copy(new TreeMap<>(Map.of("b", 1, "a", 2))) + copy(Color.RED) + copy(new java.math.BigDecimal("1.50")) + copy(Optional.class) + copy(new int[][] {{1}, {2, 3}}).getClass());
        try { copy(new Object()); } catch (NotSerializableException x) { System.out.println(x); } HashMap<Object, Object> big = new HashMap<>(); for (int i = 0; i < 500; i++) big.put(i, "v" + i); System.out.println(copy(big).equals(big) + " " + size); System.out.println(ObjectStreamClass.lookup(Dog.class).getSerialVersionUID() + " " + ObjectStreamClass.lookup(Point.class).getFields().length + ObjectStreamClass.lookup(Ext.class).getName());
        ByteArrayOutputStream b = new ByteArrayOutputStream(); DataOutputStream o = new DataOutputStream(b); o.writeUTF("h\u00e9\0\ud83d\ude00"); o.writeLong(-5); o.writeDouble(Math.E); o.writeChar('x'); o.writeBoolean(true); o.writeShort(-3); o.writeFloat(1.5f); o.writeByte(200); o.writeBytes("ab"); DataInputStream i = new DataInputStream(new ByteArrayInputStream(b.toByteArray())); System.out.println(b.size() + i.readUTF().length() + " " + i.readLong() + i.readDouble() + i.readChar() + i.readBoolean() + i.readShort() + i.readFloat() + i.readUnsignedByte() + i.available()); try { i.readInt(); } catch (EOFException x) { System.out.println("eof"); }
        BufferedReader r = new BufferedReader(new StringReader("l1\nl2\r\nl3\rl4")); System.out.println(r.readLine() + r.readLine() + r.readLine() + r.readLine() + r.readLine()); PushbackReader pb = new PushbackReader(new StringReader("ab")); int c = pb.read(); pb.unread(c); System.out.println((char) pb.read() + "" + (char) pb.read() + pb.read()); StreamTokenizer st = new StreamTokenizer(new StringReader("x = 3.5 + 'str' // c")); int n = 0; while (st.nextToken() != StreamTokenizer.TT_EOF) n += st.ttype == StreamTokenizer.TT_NUMBER ? 100 : 1; System.out.println(n); SequenceInputStream seq = new SequenceInputStream(new ByteArrayInputStream(new byte[] {1, 2}), new ByteArrayInputStream(new byte[] {3})); System.out.println(Arrays.toString(seq.readAllBytes()));
        PipedInputStream pi = new PipedInputStream(); PipedOutputStream po = new PipedOutputStream(pi); Thread t = new Thread(() -> { try (po) { for (int k = 0; k < 3000; k++) po.write(k); } catch (IOException x) { } }); t.start(); long sum = 0; int v; while ((v = pi.read()) >= 0) sum += v; System.out.println(sum); CharArrayWriter cw = new CharArrayWriter(); new PrintWriter(cw, true).printf("%d-%s%n", 5, "x"); System.out.print(cw); LineNumberReader ln = new LineNumberReader(new StringReader("a\nb\nc")); while (ln.readLine() != null) { } System.out.println(ln.getLineNumber()); InputStreamReader isr = new InputStreamReader(new ByteArrayInputStream("\u20ac\ud83d\ude00z".getBytes("UTF-8")), "UTF-8"); StringBuilder sb = new StringBuilder(); while ((v = isr.read()) >= 0) sb.append(Integer.toHexString(v)).append(' '); System.out.println(sb); ByteArrayOutputStream enc = new ByteArrayOutputStream(); Writer w = new OutputStreamWriter(enc, "UTF-16BE"); w.write("\u20aca"); w.close(); System.out.println(Arrays.toString(enc.toByteArray()));
    }
}
