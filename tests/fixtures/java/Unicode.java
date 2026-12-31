import java.nio.*;
import java.nio.charset.*;
import java.util.*;
import java.util.stream.*;

/** Properties of characters, code points, and text in other scripts. */
public class Unicode {
    /** Character sets whose bytes depend on what came before. */
    static void mail() throws Exception {
        for (String set : new String[] {"ISO-2022-JP", "x-UTF-16LE-BOM", "CESU-8"}) {
            for (String text : new String[] {"mail", "\u65e5\u672c\u8a9e\u306e\u30e1\u30fc\u30eb a~\\ \u6771\u4eac\n\u5927\u962a", "\u6771", "x\u6771 y"}) {
                byte[] bytes = text.getBytes(set);
                StringBuilder hex = new StringBuilder();
                for (byte b : bytes) hex.append(Integer.toHexString(b & 0xff)).append(' ');
                System.out.println(set + " " + hex + new String(bytes, set).equals(text));
            }
        }
    }

    /** The text for wrong bytes at the end needs more room than there is at first. */
    static void cut() throws Exception {
        for (int room = 0; room < 4; room++) {
            CharsetDecoder d = Charset.forName("UTF-16BE").newDecoder().replaceWith("x").onMalformedInput(CodingErrorAction.REPLACE);
            ByteBuffer in = ByteBuffer.wrap(new byte[] {0x6d, 0x61, 0x6d});
            StringBuilder all = new StringBuilder();
            CharBuffer out = CharBuffer.allocate(room);
            CoderResult r = d.decode(in, out, true);
            while (r.isOverflow() || !(r = d.flush(out)).isUnderflow()) {
                all.append(out.flip());
                out = CharBuffer.allocate(2);
                r = in.hasRemaining() ? d.decode(in, out, true) : CoderResult.UNDERFLOW;
            }
            System.out.println(room + " " + Integer.toHexString(all.append(out.flip()).charAt(0)) + all.substring(1));
        }
    }

    public static void main(String[] args) throws Exception {
        mail();
        cut();
        int[] samples = {'a', 'Z', '5', ' ', '_', '$', 0, 9, 0xa0, 0xdf, 0x130, 0x131, 0x149, 0x3a3, 0x3c2, 0x5d0, 0x660, 0x6dd, 0x903, 0xe01, 0x1f88, 0x2028, 0x2160, 0x20ac, 0x3042, 0xac00, 0xd800, 0xfeff, 0xfffd, 0x10400, 0x1d400, 0x1f600, 0x20000, 0xe0100, 0x10ffff, 0x378};
        for (int c : samples) System.out.print(Integer.toHexString(c) + ":" + Character.getType(c) + (Character.isLetter(c) ? "L" : "") + (Character.isDigit(c) ? "D" + Character.digit(c, 10) : "") + (Character.isUpperCase(c) ? "U" : "") + (Character.isLowerCase(c) ? "l" : "") + (Character.isTitleCase(c) ? "T" : "") + (Character.isWhitespace(c) ? "W" : "") + (Character.isSpaceChar(c) ? "S" : "") + (Character.isJavaIdentifierStart(c) ? "J" : "") + (Character.isUnicodeIdentifierPart(c) ? "I" : "") + (Character.isMirrored(c) ? "M" : "") + (Character.isIdeographic(c) ? "H" : "") + (Character.isAlphabetic(c) ? "A" : "") + (Character.isISOControl(c) ? "C" : "") + (Character.isDefined(c) ? "" : "!") + "," + Character.getNumericValue(c) + "," + Character.getDirectionality(c) + "," + Integer.toHexString(Character.toUpperCase(c)) + "," + Integer.toHexString(Character.toLowerCase(c)) + "," + Integer.toHexString(Character.toTitleCase(c)) + "," + Character.charCount(c) + " ");
        System.out.println();
        for (int c : new int[] {'a', 0x5d0, 0x3042, 0x4e00, 0x1f600, 0x430, 0x660}) System.out.print(Character.UnicodeBlock.of(c) + "/" + Character.UnicodeScript.of(c) + " ");
        System.out.println(Character.UnicodeScript.forName("Latn") + " " + Character.UnicodeBlock.forName("Cyrillic"));
        long hash = 0;
        for (int c = 0; c < 0x3000; c++) hash = hash * 31 + (Character.isLetterOrDigit(c) ? 1 : 0) + (Character.isUpperCase(c) ? 2 : 0) + Character.toLowerCase(c) * 4L;
        System.out.println(hash);
        String s = "a\ud83d\ude00b\u00e9\ud83c\uddfa\ud83c\uddf8";
        System.out.println(s.length() + " " + s.codePointCount(0, s.length()) + " " + s.codePointAt(1) + " " + s.codePointBefore(3) + " " + s.offsetByCodePoints(0, 2) + " " + s.codePoints().mapToObj(Integer::toHexString).collect(Collectors.joining(",")) + " " + new StringBuilder(s).reverse().codePointAt(0) + " " + new String(Character.toChars(0x1f600)).equals("\ud83d\ude00") + " " + Character.toString(0x1f601).length() + " " + new String(new int[] {97, 0x1f600}, 0, 2).length());
        System.out.println(Arrays.toString(s.getBytes(StandardCharsets.UTF_8)) + Arrays.toString("\ud800x".getBytes(StandardCharsets.UTF_8)) + Arrays.toString("\u20ac".getBytes(StandardCharsets.UTF_16)) + Arrays.toString("\u20ac".getBytes(StandardCharsets.UTF_16LE)) + Arrays.toString("\u00e9\u20ac".getBytes(StandardCharsets.ISO_8859_1)) + Arrays.toString("\u00e9".getBytes(StandardCharsets.US_ASCII)));
        byte[][] bad = {{(byte) 0xc3}, {(byte) 0xe2, (byte) 0x82}, {(byte) 0xc0, (byte) 0x80}, {(byte) 0xff, 65}, {(byte) 0xf0, (byte) 0x9f, 65}, {(byte) 0xf4, (byte) 0x90, (byte) 0x80, (byte) 0x80}};
        for (byte[] b : bad) System.out.print(new String(b, StandardCharsets.UTF_8).chars().mapToObj(Integer::toHexString).collect(Collectors.toList()) + " ");
        System.out.println();
        System.out.println("\u0130I\u00df\u03a3\u03c3\u03a3".toLowerCase(Locale.ROOT) + "|" + "\u00df\ufb01\u0149\u1f80".toUpperCase(Locale.ROOT) + "|" + "\u03a3".equalsIgnoreCase("\u03c2") + "stra\u00dfe".equalsIgnoreCase("STRASSE") + "|" + "\u0130".toLowerCase(Locale.ROOT).length() + "|" + "ABC".compareToIgnoreCase("abd") + " " + "a".compareTo("\u00e4"));
        System.out.println("  \u2003x\u00a0 ".strip().length() + " " + "  \u2003x ".trim().length() + " " + " \t\n".isBlank() + " " + "a\r\nb\nc\rd".lines().count() + " " + "tab\tx".translateEscapes() + "x\\ty\\u0041".length() + " " + "a\\tb\\n".translateEscapes().length() + " " + "  x\n y".stripIndent() + "|" + "x".indent(2) + "|" + "%d-%s".formatted(1, "b") + "|" + "ab".chars().sum() + String.join(":", List.of("p", "q")) + "abcabc".lastIndexOf("bc") + "abc".indexOf('c', 5) + "a,b,,".split(",").length + "a,b,,".split(",", -1).length + "x1y22z".split("\\d+").length + "aXbX".replace("X", "--") + "a.b".replaceAll(".", "z") + "Mississippi".replaceFirst("ss", "SS") + "abc".regionMatches(true, 1, "xBC", 1, 2) + "ab".repeat(3) + "ab".contentEquals(new StringBuilder("ab")) + "hello".subSequence(1, 3));
        StringBuilder b = new StringBuilder("0123456789");
        b.insert(3, "\u4e00").deleteCharAt(0).delete(5, 7).replace(0, 2, "XYZ").setCharAt(1, '-'); b.append(1.5f).append('c').append(true).append((Object) null).append(new char[] {'q'}).append("abcdef", 1, 3).append(2L).setLength(20);
        System.out.println(b + " " + b.indexOf("\u4e00") + b.lastIndexOf("e") + " " + b.length() + " " + new StringBuilder("ab").compareTo(new StringBuilder("ac")) + " " + new StringBuffer("x").append(5).reverse());
        StringTokenizer st = new StringTokenizer("a b;c", " ;", true); int n = 0; while (st.hasMoreTokens()) { n = n * 10 + st.nextToken().length(); } System.out.println(n);
        Scanner sc = new Scanner("12 0x1f 3.5 word true\nrest of line\n99999999999 1,234").useLocale(Locale.US);
        System.out.println(sc.nextInt() + " " + sc.next() + " " + sc.nextDouble() + " " + sc.next("w\\w+") + " " + sc.nextBoolean() + sc.nextLine() + "|" + sc.nextLine() + "|" + sc.hasNextInt() + sc.nextLong() + " " + sc.nextInt() + sc.hasNext()); try { sc.next(); } catch (NoSuchElementException e) { System.out.println("done"); } System.out.println(new Scanner("a1b22c").useDelimiter("\\d+").tokens().collect(Collectors.toList()) + " " + new Scanner("k=5").findInLine("(\\w)=(\\d)"));
        // Ideographs, syllables and controls have names by rules, which differ between the two platforms.
        long names = 0; int named = 0; for (int c = 0x20; c < 0x2fa20; c++) { int t = Character.getType(c); Character.UnicodeBlock block = Character.UnicodeBlock.of(c); if (t == Character.UNASSIGNED || t == Character.CONTROL || t == Character.PRIVATE_USE || t == Character.SURROGATE || Character.isIdeographic(c) || block == Character.UnicodeBlock.HANGUL_SYLLABLES) continue; names = names * 31 + Character.getName(c).hashCode(); named++; }
        System.out.println(named + " " + names + " " + Character.getName('A') + ", " + Character.getName(0x1f600));
        // Characters that this set has only by their order, and wrong bytes in front of good ones.
        System.out.println(HexFormat.of().formatHex("\u20ac\ud83d\ude00\uffff".getBytes("GB18030")) + " " + new String(HexFormat.of().parseHex("9439fc368431a439"), "GB18030").codePoints().mapToObj(Integer::toHexString).toList());
        for (String set : List.of("GB18030", "Shift_JIS", "EUC-KR")) System.out.print(new String(new byte[] {(byte) 0xd8, 0, 0x20, 'a'}, set).codePoints().mapToObj(Integer::toHexString).toList() + " "); System.out.println();
    }
}
