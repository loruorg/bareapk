import java.util.*;
import java.util.regex.*;

/** Regular expressions where Java and ICU agree. */
public class Regex {
    static void all(String p, String s, int flags) {
        Matcher m = Pattern.compile(p, flags).matcher(s);
        StringBuilder b = new StringBuilder(p + " on " + s.replace("\n", "\\n").replace("\r", "\\r") + ":");
        int n = 0;
        while (m.find() && n++ < 20) {
            b.append(" [").append(m.start()).append(',').append(m.end());
            for (int i = 1; i <= m.groupCount(); i++) b.append(' ').append(m.group(i)).append('@').append(m.start(i));
            b.append(']');
        }
        System.out.println(b + (Pattern.compile(p, flags).matcher(s).matches() ? " whole" : "") + (Pattern.compile(p, flags).matcher(s).lookingAt() ? " start" : ""));
    }
    static void all(String p, String... texts) { for (String s : texts) all(p, s, 0); }

    public static void main(String[] args) {
        all("a", "banana", "", "b"); all("a*", "baaac", ""); all("a+?b", "aaab ab"); all("(a|ab)(c|bcd)(d*)", "abcd");
        all("(a*)*", "aab"); all("(a*)+", "b"); all("(?:a|b)*?c", "ababc"); all("x{2,3}", "x xx xxx xxxx xxxxxxx"); all("(ab){2}", "ababab"); all("(a?){3}b", "aab");
        all("[a-c&&[^b]]+", "abcacb"); all("[^\\d\\s]+", "ab 12 c3"); all("[\\w&&[^\\d_]]+", "ab_12c"); all("[-a\\]]+", "a-]b"); all("[a-c[x-z]]+", "axbyd");
        all("\\bfoo\\b", "foo food foo."); all("\\Boo", "foo oo"); all("^a.*z$", "abcz", "abc\nz"); all("^\\w+$", "one\ntwo\r\nthree", Pattern.MULTILINE); all("a.b", "a\nb axb", Pattern.DOTALL); all("a$", "a\n", "a\n\n"); all("a\\z", "a\n", "a"); all("a\\Z", "a\n");
        all("(\\w+) \\1", "the the cat cat"); all("(?<year>\\d{4})-(?<month>\\d\\d)", "on 2024-05 and 1999-12"); all("(?=foo)f", "foo fa"); all("f(?!oo)", "foo fa"); all("(?<=\\$)\\d+", "$12 13 $7"); all("(?<!\\$)\\b\\d+", "$12 13 $7"); all("(?>a+)b", "aaab"); all("(?>a+)ab", "aaab"); all("a++b", "aaab"); all("a*+a", "aaa");
        all("(?i)straSSe", "STRASSE strasse"); all("\u00e4", "\u00c4\u00e4", Pattern.CASE_INSENSITIVE | Pattern.UNICODE_CASE); all("(?i:a)b", "Ab AB"); all("a(?i)b", "aB AB"); all("a b # c\n c", "abc", Pattern.COMMENTS); all("a.b*", "a.b* axb", Pattern.LITERAL); all("\\Qa.b\\E+", "a.bbb a.b"); all("\\x41\\u0042\\t\\0101", "AB\tA");
        all("\\p{Lu}\\p{Ll}+", "Hello World \u00c9t\u00e9"); all("\\P{L}+", "a1-b"); all("[\\p{L}\\p{Nd}]+", "a\u0664 b"); all("\\p{IsLatin}+", "abc\u03b1\u03b2"); all("\\p{InGreek}+", "abc\u03b1\u03b2"); all("\\p{javaUpperCase}", "aBc"); all("\\p{javaJavaIdentifierStart}\\p{javaJavaIdentifierPart}*", "a1 _b 2c $d-e", "\u20ac\u0301 \u0664x"); all("\\p{javaUnicodeIdentifierStart}\\p{javaUnicodeIdentifierPart}*", "a1 _b 2c_$d"); all(".", "\ud83d\ude00x"); all("[\ud83d\ude00-\ud83d\ude4f]", "a\ud83d\ude01");
        all("\\R", "a\r\nb\nc"); all("(a)|(b)", "ab"); all("(a(b)?)+", "abab a"); all("(?:(a)|b)*", "ab"); all("([ab])*c", "abc"); all("^(?:(\\d+)|(\\w+))$", "123", "abc");
        all("(\\d+)(?:px|em)(?=;)", "12px;3em 4em;"); all("\"((?:[^\"\\\\]|\\\\.)*)\"", "say \"a \\\"b\\\"\" and \"c\""); all("(?s).*?end", "x\nend end"); all("\\d+(?:\\.\\d+)?|[-+*/()]", "3.14*(2-10)");
        System.out.println("a1b22".replaceAll("(\\d+)", "<$1>") + "x.y".replaceAll(".", "$0$0") + "aaa".replaceFirst("a", "\\$") + "John Smith".replaceAll("(?<f>\\w+) (?<l>\\w+)", "${l} ${f}") + Pattern.compile("\\w").matcher("ab").replaceAll(r -> r.group().toUpperCase() + "$".length()));
        Matcher m = Pattern.compile("(\\w)(\\d)").matcher("a1 b2 c3"); StringBuffer sb = new StringBuffer(); while (m.find()) m.appendReplacement(sb, m.group(2) + m.group(1)); m.appendTail(sb); System.out.println(sb);
        m = Pattern.compile("\\d+").matcher("ab123cd45"); m.region(3, 8); System.out.println(m.find() + m.group() + m.hitEnd() + m.find() + " " + m.regionStart() + m.regionEnd()); m.reset("9"); System.out.println(m.matches() + " " + m.hitEnd() + m.toMatchResult().group());
        m = Pattern.compile("^b").matcher("ab"); m.region(1, 2); System.out.println(m.find()); m.useAnchoringBounds(false); m.region(1, 2); System.out.println(m.find()); m = Pattern.compile("(?<=a)b").matcher("ab"); m.region(1, 2); System.out.println(m.find()); m.useTransparentBounds(true); m.region(1, 2); System.out.println(m.find());
        System.out.println(Pattern.compile(",").splitAsStream("a,b,c").toList() + Arrays.toString(Pattern.compile("\\s*,\\s*").split(" a , b,c ")) + Pattern.quote("a.b") + Pattern.matches("a+", "aaa") + Pattern.compile("a").asPredicate().test("cat") + Pattern.compile("x", Pattern.CASE_INSENSITIVE).flags() + Pattern.compile("a|b"));
        for (String bad : new String[] {"(", "a)", "[a", "*a", "a{2,1}", "[a-\\w]", "[\\w-a]", "\\p{Nope}", "(?<n>a)(?<n>b)", "\\k<x>"}) try { Pattern.compile(bad); System.out.println(bad + " ok"); } catch (PatternSyntaxException e) { System.out.println(bad + " bad"); }
        try { m.group(9); } catch (IndexOutOfBoundsException | IllegalStateException e) { System.out.println("no group"); }
        // Long texts and deep nesting must not use up the stack.
        String big = "ab".repeat(20000); System.out.println(Pattern.compile("[ab]*").matcher(big).matches() + " " + Pattern.compile("(?:a|b)*").matcher("ab".repeat(1000)).matches() + " " + big.replaceAll("b", "").length() + " " + big.split("a").length);
        StringBuilder csv = new StringBuilder(); for (int i = 0; i < 2000; i++) csv.append(i).append(",\"x").append(i).append("\";"); int n = 0; long sum = 0; m = Pattern.compile("(\\d+),\"([a-z]\\d+)\";").matcher(csv); while (m.find()) { n++; sum += Integer.parseInt(m.group(1)) + m.group(2).length(); } System.out.println(n + " " + sum);
        System.out.println(Arrays.toString("2024-01-02T03:04".split("[-T:]")) + "camelCaseString".replaceAll("([A-Z])", "_$1").toLowerCase() + "  a  b ".trim().split("\\s+").length + "user@mail.example.com".matches("[\\w.]+@[\\w.]+\\.\\w{2,}"));
        Scanner s = new Scanner("name=5; other = 7;\nlast"); s.useDelimiter("\\s*[=;]\\s*"); System.out.println(s.next() + s.nextInt() + s.next() + s.nextInt() + s.findInLine("x") + s.hasNext());
    }
}
