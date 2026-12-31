import java.util.Random;

/** All ways to add to a `StringBuilder`, with the room that it has afterwards. */
public class Builders {
    static void show(StringBuilder b) {
        System.out.println(b.length() + " " + b.capacity() + " " + b.toString().hashCode() + " " + b);
    }

    static StringBuilder numbers() {
        StringBuilder b = new StringBuilder();
        for (int i : new int[] {0, -1, 9, 10, 99, -100, 12345, Integer.MAX_VALUE, Integer.MIN_VALUE}) {
            b.append(i).append(',');
        }
        for (long j : new long[] {0L, -7L, 10_000_000_000L, Long.MAX_VALUE, Long.MIN_VALUE}) {
            b.append(j).append(' ');
        }
        return b.append(true).append(false).append(1.5f).append(-2.25).append((Object) null).append((String) null);
    }

    static StringBuilder random(Random r, int pieces) {
        String[] texts = {"", "a", "abc", "é", "äöü", "Привет", "日本", "\u0000", "\ud83d\ude00", "0123456789abcdef0"};
        char[] letters = {'x', 'é', 'Ж', '\u0000', '\ud83d', '\uffff', '\u007f', '\u0080', '\u00ff', '\u0100'};
        StringBuilder b = r.nextBoolean() ? new StringBuilder() : new StringBuilder(r.nextInt(5));
        for (int i = 0; i < pieces; i++) {
            switch (r.nextInt(12)) {
                case 0: case 1: b.append(texts[r.nextInt(texts.length)]); break;
                case 2: b.append(letters[r.nextInt(letters.length)]); break;
                case 3: b.append(r.nextInt()); break;
                case 4: b.append(r.nextLong() >> r.nextInt(64)); break;
                case 5: b.append(r.nextBoolean()); break;
                case 6: b.append(new StringBuilder("in").append(r.nextInt(100))); break;
                case 7: b.append("0123456789", 2, 5 + r.nextInt(5)); break;
                case 8: b.setLength(b.length() / 2 + r.nextInt(3)); break;
                case 9: b.insert(b.length() / 2, letters[r.nextInt(letters.length)]); break;
                case 10: if (b.length() > 0) { b.deleteCharAt(b.length() / 2).reverse(); } break;
                default: b.append(new char[] {'q', letters[r.nextInt(letters.length)]}); break;
            }
        }
        return b;
    }

    public static void main(String[] args) {
        show(numbers());
        StringBuilder b = new StringBuilder(3);
        show(b);
        for (String s : new String[] {"abc", "d", "", "éé", "日", "end"}) {
            show(b.append(s));
        }
        StringBuffer f = new StringBuffer("buffer");
        System.out.println(f.append(1).append('é').append("日本").append(-5L).append(true) + " " + f.capacity());
        StringBuilder wide = new StringBuilder("text ").append("Привет 日本 ").appendCodePoint(0x1f600).append(" end");
        for (int i = 0; i < wide.length(); i += 3) {
            System.out.println(wide.substring(i) + "|" + wide.substring(i, i + 2) + "|" + wide.subSequence(0, i) + "|" + wide.indexOf("日", i));
        }
        Random r = new Random(5);
        long all = 0;
        for (int i = 0; i < 4000; i++) {
            StringBuilder made = random(r, r.nextInt(30));
            all = all * 31 + made.toString().hashCode() + made.capacity() + made.length();
        }
        System.out.println(all);
        StringBuilder large = new StringBuilder();
        for (int i = 0; i < 100_000; i++) {
            large.append(i % 7 == 0 ? "seven" : "n").append(i);
        }
        System.out.println(large.length() + " " + large.capacity() + " " + large.toString().hashCode());
    }
}
