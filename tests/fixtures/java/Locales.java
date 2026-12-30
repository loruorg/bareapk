import java.text.*;
import java.util.*;

/** Numbers, money, dates and lists in several languages. */
public class Locales {
    static String clean(String s) { StringBuilder b = new StringBuilder(); for (char c : s.toCharArray()) b.append(c == '\u00a0' || c == '\u202f' ? '_' : c); return b.toString(); }

    public static void main(String[] args) throws Exception {
        Locale[] all = {Locale.US, Locale.GERMANY, Locale.FRANCE, new Locale("pt", "BR"), new Locale("ru", "RU"), new Locale("hi", "IN"), Locale.JAPAN, new Locale("sv", "SE"), new Locale("pl", "PL")};
        for (Locale l : all) {
            NumberFormat n = NumberFormat.getInstance(l), i = NumberFormat.getIntegerInstance(l), p = NumberFormat.getPercentInstance(l);
            DecimalFormatSymbols s = DecimalFormatSymbols.getInstance(l);
            System.out.println(l + " " + clean(n.format(l.getLanguage().equals("hi") ? -567.891 : -1234567.891)) + " " + clean(i.format(2.5)) + clean(i.format(3.5)) + " " + clean(p.format(0.256)) + " " + clean("" + s.getGroupingSeparator()) + s.getDecimalSeparator() + " " + n.parse(n.format(98765.25)) + " " + l.getDisplayLanguage(Locale.ENGLISH) + "/" + l.getDisplayLanguage(l) + "/" + l.getDisplayCountry(l) + " " + l.toLanguageTag() + " " + l.getISO3Language() + l.getISO3Country());
        }
        for (Locale l : new Locale[] {Locale.US, Locale.GERMANY, Locale.JAPAN, Locale.UK}) { NumberFormat m = NumberFormat.getCurrencyInstance(l); System.out.println(clean(m.format(1234.5)) + " " + Currency.getInstance(l).getCurrencyCode() + Currency.getInstance(l).getDefaultFractionDigits()); }
        DecimalFormatSymbols us = DecimalFormatSymbols.getInstance(Locale.US);
        for (String pattern : new String[] {"#,##0.00", "0.###E0", "000.0#", "#%", "'x'0;(0)", "\u00a4#,##0.00"}) { DecimalFormat d = new DecimalFormat(pattern, us); System.out.print(d.format(12345.678) + " " + d.format(-0.0456) + " | "); }
        System.out.println();
        DecimalFormat d = new DecimalFormat("#,##0.##", us);
        ParsePosition pos = new ParsePosition(2);
        System.out.println(d.parse("ab1,234.5xyz", pos) + " " + pos.getIndex() + " " + d.parse("-7", new ParsePosition(0)) + " " + d.parse("x", new ParsePosition(0)));
        try { d.parse("nothing"); } catch (ParseException e) { System.out.println("parse " + e.getErrorOffset()); }
        d.setRoundingMode(java.math.RoundingMode.DOWN); d.setMaximumFractionDigits(1); d.setMinimumIntegerDigits(3); d.setPositivePrefix("+");
        System.out.println(d.format(5.99) + " " + d.format(new java.math.BigDecimal("123456789012345678901234567890.15")) + " " + d.format(Double.POSITIVE_INFINITY));
        TimeZone.setDefault(TimeZone.getTimeZone("UTC"));
        Date when = new Date(1709210096789L);
        for (Locale l : new Locale[] {Locale.US, Locale.GERMANY, Locale.FRANCE, new Locale("es", "ES"), new Locale("ru", "RU"), Locale.JAPAN}) System.out.println(l + " " + clean(new SimpleDateFormat("EEEE EEE d MMMM MMM yyyy", l).format(when)) + " | " + clean(DateFormat.getDateInstance(DateFormat.LONG, l).format(when)) + " | " + clean(DateFormat.getDateInstance(DateFormat.SHORT, l).format(when)) + " | " + Arrays.toString(DateFormatSymbols.getInstance(l).getShortWeekdays()));
        SimpleDateFormat iso = new SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSSXXX D w F k K h a", Locale.US);
        System.out.println(iso.format(when) + " " + new SimpleDateFormat("yyyy-MM-dd HH:mm z", Locale.US).parse("2024-02-29 13:00 GMT").getTime() + " " + new SimpleDateFormat("dd.MM.yy HH:mm Z", Locale.US).parse("01.02.03 04:05 +0230").getTime());
        SimpleDateFormat strict = new SimpleDateFormat("yyyy-MM-dd", Locale.US);
        System.out.print(strict.format(strict.parse("2023-02-31")) + " ");
        strict.setLenient(false);
        try { strict.parse("2023-02-31"); } catch (ParseException e) { System.out.println("strict " + e.getErrorOffset()); }
        System.out.println(MessageFormat.format("{0} has {1,number,integer} {2} on {3,date,yyyy}, {1,choice,0#none|1#one|1<many {1}} '{x}' it''s", "Ann", 1234, "files", when) + " " + new MessageFormat("{1} {0}", Locale.US).parse("b a")[0] + " " + new ChoiceFormat("0#zero|1#one|2#more").format(5));
        GregorianCalendar c = new GregorianCalendar(2024, Calendar.JANUARY, 31, 10, 20, 30);
        c.add(Calendar.MONTH, 1); String s1 = c.get(Calendar.DAY_OF_MONTH) + "/" + (c.get(Calendar.MONTH) + 1); c.roll(Calendar.DAY_OF_MONTH, 3); c.set(Calendar.DAY_OF_WEEK, Calendar.MONDAY);
        System.out.println(s1 + " " + c.getTimeInMillis() + " " + c.get(Calendar.DAY_OF_YEAR) + " " + c.getActualMaximum(Calendar.DAY_OF_MONTH) + " " + c.isLeapYear(2100) + " " + c.get(Calendar.WEEK_OF_YEAR) + c.getFirstDayOfWeek() + " " + c.getDisplayName(Calendar.MONTH, Calendar.LONG, Locale.FRANCE));
        TimeZone ny = TimeZone.getTimeZone("America/New_York"), odd = TimeZone.getTimeZone("GMT+5:30");
        System.out.println(ny.getOffset(1720000000000L) + " " + ny.getOffset(1700000000000L) + " " + ny.inDaylightTime(new Date(1720000000000L)) + ny.useDaylightTime() + " " + odd.getID() + odd.getRawOffset() + " " + TimeZone.getTimeZone("Nowhere/Else").getID() + " " + Arrays.asList(TimeZone.getAvailableIDs()).contains("Asia/Tokyo"));
        GregorianCalendar z = new GregorianCalendar(ny, Locale.US); z.setTimeInMillis(1710054000000L); String before = z.get(Calendar.HOUR_OF_DAY) + ":" + z.get(Calendar.ZONE_OFFSET); z.add(Calendar.HOUR, 1); System.out.println(before + " " + z.get(Calendar.HOUR_OF_DAY) + " " + z.get(Calendar.DST_OFFSET));
        System.out.println(String.format(Locale.GERMANY, "%,.2f %e %tB %<tA", 12345.678, 0.00012, when) + " " + String.format(Locale.FRANCE, "%tc", when).length() + " " + "TITLE".toLowerCase(new Locale("tr")) + "i".toUpperCase(new Locale("tr")) + "\u00df".toUpperCase(Locale.GERMAN));
        Collator col = Collator.getInstance(Locale.GERMANY); String[] words = {"Zebra", "\u00c4pfel", "apfel", "Apfel", "\u00d6l", "ofen"}; Arrays.sort(words, col); System.out.println(Arrays.toString(words)); Collator sv = Collator.getInstance(new Locale("sv", "SE")); Arrays.sort(words, sv); System.out.println(Arrays.toString(words)); col.setStrength(Collator.PRIMARY); System.out.println(col.compare("a", "\u00c4") + " " + col.equals("x", "X"));
        BreakIterator w = BreakIterator.getWordInstance(Locale.US); w.setText("Hello, big world. It's 3.5!"); StringBuilder sb = new StringBuilder(); for (int st = w.first(), e = w.next(); e != BreakIterator.DONE; st = e, e = w.next()) sb.append(st).append('-').append(e).append(' '); BreakIterator se = BreakIterator.getSentenceInstance(Locale.US); se.setText("One. Two! Three?"); for (int e = se.next(); e != BreakIterator.DONE; e = se.next()) sb.append(e).append(','); System.out.println(sb);
        System.out.println(Normalizer.normalize("\u00e9\ufb01", Normalizer.Form.NFKD).length() + " " + Normalizer.isNormalized("e\u0301", Normalizer.Form.NFC) + " " + Normalizer.normalize("e\u0301", Normalizer.Form.NFC).equals("\u00e9") + " " + new Bidi("abc \u05d0\u05d1", Bidi.DIRECTION_DEFAULT_LEFT_TO_RIGHT).getRunCount() + new Bidi("abc", Bidi.DIRECTION_DEFAULT_LEFT_TO_RIGHT).isLeftToRight());
    }
}
