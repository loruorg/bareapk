import java.nio.charset.StandardCharsets;
import java.util.*;

/** `String`, `StringBuilder` and what they do with characters outside of ASCII. */
public class Strings {
    public static void main(String[] args) {
        String a = "Hello, World", u = "Gr\u00fc\u00dfe \u20ac \ud83d\ude00 \u4f60\u597d", n = "a\0b";
        for (String s : new String[] {a, u, n, "", " \t x \n"}) {
            System.out.println(s.length() + " " + s.hashCode() + " [" + s.trim() + "] [" + s.strip() + "] " + s.isEmpty() + s.isBlank()
                + " " + s.toUpperCase(Locale.ROOT) + " " + s.toLowerCase(Locale.ROOT) + " " + s.codePointCount(0, s.length()));
            byte[] b = s.getBytes(StandardCharsets.UTF_8);
            System.out.println(Arrays.toString(b) + " " + new String(b, StandardCharsets.UTF_8).equals(s)
                + Arrays.toString(s.getBytes(StandardCharsets.ISO_8859_1)) + Arrays.toString(s.getBytes(StandardCharsets.US_ASCII)));
            System.out.println(Arrays.toString(s.getBytes(StandardCharsets.UTF_16)));
        }
        System.out.println(a.indexOf('o') + " " + a.indexOf('o', 5) + " " + a.lastIndexOf('o') + " " + a.indexOf("World") + " " + a.indexOf("x")
            + " " + a.lastIndexOf("l") + " " + a.contains("lo, W") + a.startsWith("Hell") + a.endsWith("ld") + a.startsWith("World", 7));
        System.out.println(u.indexOf(0x1f600) + " " + u.indexOf('\u20ac') + " " + u.indexOf("\u4f60") + " " + u.charAt(2) + u.codePointAt(8) + " " + u.substring(8, 10));
        System.out.println(a.replace('l', 'L') + a.replace("World", "") + a.replaceAll("[aeiou]", "*") + a.replaceFirst("l+", "_") + "aaa".replace("aa", "b"));
        System.out.println(Arrays.toString("a,b,,c,,".split(",")) + Arrays.toString("a,b,,c,,".split(",", -1)) + Arrays.toString("a1b22c".split("\\d+")) + Arrays.toString("".split(",")) + Arrays.toString("abc".split("")));
        System.out.println(String.join("-", "x", "y", "z") + String.join("/", List.of("1", "2")) + "ab".repeat(3) + "x".concat("y") + "\u00e9".repeat(2));
        System.out.println("apple".compareTo("banana") + " " + "a".compareTo("abc") + " " + "ABC".compareToIgnoreCase("abd") + " " + "Stra\u00dfe".equalsIgnoreCase("STRASSE") + "\u00c9".equalsIgnoreCase("\u00e9"));
        System.out.println("a" + 1 + 2L + 3.0f + 4.0 + 'c' + true + null + new int[0].length + (char) 66);
        StringBuilder s = new StringBuilder("0123456789");
        s.insert(5, "abc").deleteCharAt(0).delete(1, 3).reverse().append(1.5f).append(new char[] {'x', 'y'}).append("hello", 1, 3).setCharAt(0, '!');
        s.replace(2, 4, "REPL").append((Object) null).append(-1L).append(false);
        System.out.println(s + " " + s.length() + " " + s.indexOf("REPL") + " " + s.lastIndexOf("l") + s.charAt(3));
        s.setLength(3);
        System.out.println(s + "|" + new StringBuilder("a\ud83d\ude00b").reverse() + "|" + new StringBuffer("x").append(1).append('\u00e9').reverse());
        s.setLength(5);
        System.out.println((int) s.charAt(4) + " " + s.length());
        System.out.println("a\tb\\n\"" + """
            text "block"
              indented \
            joined
            """);
        System.out.println(new String(new char[] {'a', 'b', 'c'}, 1, 2) + new String(new int[] {0x1f600, 65}, 0, 2) + String.valueOf(new char[] {'q'}) + String.copyValueOf(new char[] {'r', 's'}, 1, 1));
        String i1 = new String("intern"), i2 = "intern";
        System.out.println((i1 == i2) + " " + (i1.intern() == i2) + " " + ("in" + "tern" == i2));
        System.out.println("A-B-C".chars().filter(Character::isLetter).mapToObj(c -> (char) c + "").reduce("", String::concat) + "l1\nl2\r\nl3".lines().toList());
        byte[] bad = {(byte) 0xc3, (byte) 0x28, 'a', (byte) 0xe2, (byte) 0x82, (byte) 0xf0, (byte) 0x9f, (byte) 0x98, 'z', (byte) 0xff};
        System.out.println(new String(bad, StandardCharsets.UTF_8) + new String(bad, StandardCharsets.ISO_8859_1).length() + new String(bad, StandardCharsets.US_ASCII));
        System.out.println("\u0130I\u0131i".toLowerCase(Locale.ROOT).length() + "\u03a3\u0391\u03a3".toLowerCase(Locale.ROOT) + "\ufb01\u00df".toUpperCase(Locale.ROOT));
        System.out.println("titleI".toUpperCase(new Locale("tr")) + "TITLE".toLowerCase(new Locale("tr")));
        System.out.println("  x ".stripLeading() + "|" + "  x ".stripTrailing() + "|" + "a\\tb".translateEscapes() + "%d-%s".formatted(5, "z"));
        System.out.println(a.regionMatches(true, 7, "WORLD", 0, 5) + " " + a.matches("H.*d") + " " + "b".compareTo("a\u00e9") + " " + a.subSequence(0, 4) + a.contentEquals(new StringBuilder(a)));
        // Equal and different texts of both widths, the same object, other types, and null.
        Object[] all = {"", new String(""), "a", "ab", "abc", new String("abc"), "abd", "\u00e9a", "\u0416a", new String("\u0416a"), "\u0416b", null, 'a', new StringBuilder("ab"), 7};
        for (Object x : all) {
            StringBuilder row = new StringBuilder();
            for (Object y : all) row.append(x instanceof String ? (((String) x).equals(y) ? '1' : '0') : '-');
            System.out.println(row);
        }
    }
}
