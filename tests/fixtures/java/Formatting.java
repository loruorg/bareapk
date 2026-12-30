import java.math.*;
import java.util.*;

/** Each conversion and flag of `java.util.Formatter`, and what it refuses. */
public class Formatting {
    static String f(String p, Object... a) { try { return "[" + String.format(Locale.US, p, a) + "]"; } catch (IllegalFormatException e) { return "{" + e.getClass().getSimpleName() + "}"; } }
    static class Fmt implements Formattable { public void formatTo(Formatter f, int flags, int width, int precision) { f.format("F%d,%d,%d", flags, width, precision); } }

    public static void main(String[] args) {
        System.out.println(f("%5d|%-5d|%05d|%+d|%,d|%(d|% d", 42, 42, 42, 42, 1234567, -5, 7) + f("%x|%X|%#x|%o|%#o|%08x|%x", 255, 255, 255, 8, 8, -1, (byte) -1) + f("%d %d %d %d", (byte) 1, (short) 2, 3L, new BigInteger("99999999999999999999")) + f("%x %,d %+d", new BigInteger("-ff", 16), new BigInteger("1234567890123"), BigInteger.ONE));
        System.out.println(f("%f|%.2f|%10.3f|%-10.1f|%+.0f|%,.2f|%(.1f|%010.2f", 1.5, 2.345, 3.14159, 2.25, 0.5, 1234567.891, -3.3, -1.5) + f("%e|%.3E|%g|%g|%.3g|%g", 12345.678, 0.00012345, 12345.678, 0.00001234, 99.95, 0.0) + f("%a|%a|%.2a", 1.0, -0.1, 3.14159) + f("%f %e %s %.1f %f", Double.NaN, Double.POSITIVE_INFINITY, -0.0, -0.04, Double.NEGATIVE_INFINITY) + f("%.3f %s %.10f", new BigDecimal("1.23456"), new BigDecimal("1E-10"), 0.1f));
        System.out.println(f("%s|%10s|%-10s|%.2s|%S|%s|%s", "abc", "abc", "abc", "abc", "abc", null, List.of(1, 2)) + f("%c|%C|%5c|%c|%c", 'x', 'y', 'z', 0x1f600, null) + f("%b|%B|%b|%.1b", true, false, null, true) + f("%h|%H|%h", "hi", 255, null) + f("%n").length() + f("%%|%5%|%-5%|") + f("%2$s %1$s %<s %s %s", "a", "b") + f("%s|%10.3s|%#s", new Fmt(), new Fmt(), new Fmt()));
        Calendar c = new GregorianCalendar(TimeZone.getTimeZone("GMT+2"), Locale.US); c.setTimeInMillis(1709210096789L); System.out.println(f("%tY-%<tm-%<td %<tH:%<tM:%<tS.%<tL %<tz %<tp %<tB %<tb %<tA %<ta %<tj %<ty %<te %<tk %<tl %<tI %<ts %<tQ %<tN %<tC", c) + f("%tF %<tT %<tD %<tr %<tR", c) + f("%TA %tb", c, java.time.LocalDate.of(2024, 5, 6)));
        for (Object[] bad : new Object[][] {{"%d", "x"}, {"%d", 1.5}, {"%f", 1}, {"%c", "s"}, {"%s"}, {"%q", 1}, {"%-d", 1}, {"%05s", "a"}, {"%.2d", 1}, {"%+s", "a"}, {"%,x", 5}, {"%3$s", 1}, {"%", 1}, {"%tZQ", 1}, {"%+ d", 1}, {"%-05d", 1}, {"%c", 0x110000}, {"%#d", 5}, {"%5n"}}) System.out.print(f((String) bad[0], Arrays.copyOfRange(bad, 1, bad.length)) + " "); System.out.println();
        StringBuilder sb = new StringBuilder(); Formatter fm = new Formatter(sb, Locale.GERMANY); fm.format("%,.1f", 9876.54).format("%s", 1); System.out.println(sb + " " + fm.locale() + " " + (fm.out() == sb)); fm.close(); try { fm.format("x"); } catch (FormatterClosedException e) { System.out.println("closed"); } System.out.println(String.format("%s %s", new int[0].length, "\u00e4\u20ac") + String.valueOf(new char[] {'o', 'k'}) + String.valueOf((Object) null) + String.copyValueOf(new char[] {'a', 'b', 'c'}, 1, 2)); System.out.println("""
            Text block: "quotes" and \
            joined line
              indented\tx
            end""");
    }
}
