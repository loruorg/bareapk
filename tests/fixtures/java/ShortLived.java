import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashMap;
import java.util.Iterator;
import java.util.LinkedList;
import java.util.List;
import java.util.Map;
import java.util.function.IntBinaryOperator;
import java.util.function.Supplier;

/** Objects that live for a short time, in methods that run often enough to be compiled in every way. */
public class ShortLived {
    static class Point {
        int x;
        int y;

        Point(int x, int y) {
            this.x = x;
            this.y = y;
        }

        Point plus(Point o) {
            return new Point(x + o.x, y + o.y);
        }

        int dot(Point o) {
            return x * o.x + y * o.y;
        }
    }

    static class Mixed {
        byte b;
        short s;
        char c;
        boolean z;
        long j;
        float f;
        double d;
        Object o;
        volatile int v;
    }

    static class Node {
        Node next;
        int value;
    }

    static class Base {
        int kind() {
            return 1;
        }

        int twice() {
            return kind() * 2;
        }
    }

    static class Derived extends Base {
        final int more;

        Derived(int more) {
            this.more = more;
        }

        @Override
        int kind() {
            return 10 + more;
        }
    }

    static Object kept;
    static int count;

    static int points(int n) {
        Point sum = new Point(0, 0);
        for (int i = 0; i < n; i++) {
            sum = sum.plus(new Point(i, -i * 3));
        }
        return sum.dot(new Point(7, 11));
    }

    static int inPlace(int n) {
        Point p = new Point(1, 2);
        for (int i = 0; i < n; i++) {
            int t = p.x;
            p.x = p.y + i;
            p.y = t ^ i;
        }
        return p.x * 31 + p.y;
    }

    /** Values must have the width of their fields. */
    static long widths(int i) {
        Mixed m = new Mixed();
        long before = m.b + m.s + m.c + (m.z ? 1 : 0) + m.j + (long) m.f + (long) m.d + (m.o == null ? 5 : 6) + m.v;
        m.b = (byte) i;
        m.s = (short) (i * 77);
        m.c = (char) (i * -5);
        m.z = (i & 4) != 0;
        m.j = i * 0x1_0000_0001L;
        m.f = i / 3f;
        m.d = i / 7d;
        m.v = i;
        m.o = m.z ? "yes" : null;
        m.b++;
        m.c--;
        return before + m.b + m.s + m.c + (m.z ? 1 : 0) + m.j + Float.floatToIntBits(m.f)
                + Double.doubleToLongBits(m.d) + (m.o == null ? 0 : 3) + m.v;
    }

    /** The object goes away on one way only. */
    static int sometimesKept(int i) {
        Point p = new Point(i, i + 1);
        p.y += 5;
        if (i % 100 == 99) {
            kept = p;
        }
        p.x++;
        return p.x + p.y;
    }

    /** Two ways make an object, and later code does not know which one it has. */
    static int eitherOf(int i) {
        Base b = (i & 1) == 0 ? new Base() : new Derived(i & 7);
        Point p = (i & 2) == 0 ? new Point(i, 1) : new Point(1, i);
        return b.twice() + p.x * 3 + p.y;
    }

    /** The object of the last round is not the object of this one. */
    static int lastRound(int n) {
        Point last = null;
        int same = 0;
        int sum = 0;
        for (int i = 0; i < n; i++) {
            Point p = new Point(i, i * i);
            if (last != null) {
                sum += last.x * p.y - p.x * last.y;
                if (last == p) {
                    same++;
                }
            }
            last = p;
        }
        return sum * 10 + same;
    }

    static int list(int n) {
        Node head = null;
        for (int i = 0; i < n; i++) {
            Node made = new Node();
            made.value = i;
            made.next = head;
            head = made;
        }
        int sum = 0;
        for (Node at = head; at != null; at = at.next) {
            sum = sum * 3 + at.value;
        }
        return sum;
    }

    static int identity(int i) {
        Point a = new Point(i, i);
        Point b = new Point(i, i);
        Point c = a;
        Object o = b;
        int r = 0;
        if (a == b) r |= 1;
        if (a == c) r |= 2;
        if (o instanceof Point) r |= 4;
        if (o instanceof Comparable) r |= 8;
        if (((Point) o).x == i) r |= 16;
        if (a.equals(c)) r |= 32;
        if (a.equals(b)) r |= 64;
        if (o.getClass() == Point.class) r |= 128;
        return r;
    }

    static int locked(int i) {
        Point p = new Point(i, 0);
        synchronized (p) {
            p.y = i * 2;
            synchronized (p) {
                p.x++;
            }
        }
        return p.x + p.y;
    }

    /** The fields have what they had when the exception came. */
    static int thrown(int[] a, int i) {
        Point p = new Point(1, 1);
        try {
            p.x = 2;
            p.y = a[i];
            p.x = 3;
            p.y += a[i + 1];
            p.x = 4;
        } catch (ArrayIndexOutOfBoundsException e) {
            return p.x * 1000 + p.y;
        } finally {
            count += p.x;
        }
        return p.x * 100 + p.y;
    }

    static int thrownItself(int i) {
        try {
            IllegalStateException e = new IllegalStateException("number " + i);
            if ((i & 3) == 0) {
                throw e;
            }
            return 1;
        } catch (IllegalStateException e) {
            return e.getMessage().length();
        }
    }

    static int iterators(List<Integer> list, Map<Integer, Integer> map) {
        int sum = 0;
        for (Integer i : list) {
            sum += i;
        }
        for (Iterator<Integer> i = list.iterator(); i.hasNext(); ) {
            sum ^= i.next();
        }
        for (Map.Entry<Integer, Integer> e : map.entrySet()) {
            sum += e.getKey() * e.getValue();
        }
        return sum;
    }

    static int changedWhileRead(List<Integer> list) {
        try {
            for (Integer i : list) {
                if (i == 3) {
                    list.add(i);
                }
            }
            return 0;
        } catch (java.util.ConcurrentModificationException e) {
            list.remove(list.size() - 1);
            return 1;
        }
    }

    static int functions(int i) {
        int add = i & 15;
        IntBinaryOperator f = (a, b) -> a * b + add;
        Supplier<Point> s = () -> new Point(add, i);
        Comparator<Point> c = (a, b) -> a.x - b.x;
        return f.applyAsInt(i, 3) + s.get().y + c.compare(new Point(i, 0), s.get());
    }

    static class Range implements Iterable<Integer> {
        final int from;
        final int to;

        Range(int from, int to) {
            this.from = from;
            this.to = to;
        }

        @Override
        public Iterator<Integer> iterator() {
            return new Iterator<Integer>() {
                int at = from;

                @Override
                public boolean hasNext() {
                    return at < to;
                }

                @Override
                public Integer next() {
                    return at++;
                }
            };
        }
    }

    static int ranges(int n) {
        int sum = 0;
        for (int i : new Range(3, n)) {
            for (int j : new Range(i, i + 3)) {
                sum = sum * 7 + i * j;
            }
        }
        return sum;
    }

    static int boxes(int n) {
        Integer sum = 0;
        Long wide = 1L;
        for (int i = 0; i < n; i++) {
            sum += i * 1000;
            wide = wide * 3 + sum;
        }
        return sum + wide.hashCode();
    }

    static int strings(int i) {
        StringBuilder b = new StringBuilder();
        b.append(i).append(':').append(i * 2L);
        String s = new String(b);
        return s.hashCode() + new String(new char[] {'a', (char) ('a' + i % 20)}).charAt(1);
    }

    public static void main(String[] args) {
        // A test runs the program twice.
        count = 0;
        List<Integer> list = new ArrayList<>();
        List<Integer> linked = new LinkedList<>();
        Map<Integer, Integer> map = new HashMap<>();
        for (int i = 0; i < 40; i++) {
            list.add(i * 300);
            linked.add(i * 7);
            map.put(i, i * i);
        }
        list.set(5, 3);
        int[] numbers = {5, 6, 7, 8};
        long[] sums = new long[20];
        for (int i = 0; i < 20_000; i++) {
            int n = i % 23;
            sums[0] = sums[0] * 31 + points(n);
            sums[1] = sums[1] * 31 + inPlace(n);
            sums[2] = sums[2] * 31 + widths(i * 37 - 5000);
            sums[3] = sums[3] * 31 + sometimesKept(i);
            sums[4] = sums[4] * 31 + eitherOf(i);
            sums[5] = sums[5] * 31 + lastRound(n);
            sums[6] = sums[6] * 31 + list(n);
            sums[7] = sums[7] * 31 + identity(i);
            sums[8] = sums[8] * 31 + locked(i);
            sums[9] = sums[9] * 31 + thrown(numbers, i % 6);
            sums[10] = sums[10] * 31 + (i % 50 == 0 ? thrownItself(i / 50) : 0);
            if (i % 8 == 0) {
                sums[11] = sums[11] * 31 + iterators(list, map) + iterators(linked, map);
                sums[12] = sums[12] * 31 + changedWhileRead(list);
            }
            sums[13] = sums[13] * 31 + functions(i);
            sums[14] = sums[14] * 31 + ranges(n);
            sums[15] = sums[15] * 31 + boxes(n);
            sums[16] = sums[16] * 31 + strings(i);
        }
        for (int i = 0; i < 17; i++) {
            System.out.println(i + " " + sums[i]);
        }
        Point last = (Point) kept;
        System.out.println(last.x + " " + last.y + " " + count + " " + list.size());
    }
}
