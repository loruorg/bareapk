import java.math.*;
import java.util.*;

/** `String.format` and the text of floating-point numbers. */
public class Format {
    public static void main(String[] args) {
        System.out.println(String.format(Locale.ROOT, "%d %5d|%-5d|%05d %,d %+d %(d %x %X %#x %o %h", 42, 42, 42, 42, 1234567, 42, -42, 255, 255, 255, 8, "hi"));
        System.out.println(String.format(Locale.ROOT, "%s %10s|%-10s|%.2s %S %c %b %n%%", "str", "str", "str", "str", "str", 'c', true).trim());
        System.out.println(String.format(Locale.ROOT, "%f %.2f %10.3f|%-10.1f|%e %.3E %g %a", Math.PI, Math.PI, Math.PI, Math.PI, 12345.678, 0.00012345, 0.0001, 1.0));
        System.out.println(String.format(Locale.ROOT, "%2$s %1$s %<s %s", "a", "b") + String.format("%s %s", null, new int[0].length) + String.format("%08.2f|%,.2f", -3.14159, 1234567.891));
        System.out.println(String.format(Locale.GERMANY, "%,.2f", 1234567.891) + " " + String.format(Locale.FRANCE, "%.3f", 2.5));
        System.out.println(String.format("%tY-%<tm-%<td %<tH:%<tM:%<tS", new GregorianCalendar(2024, 1, 29, 13, 5, 9)));
        System.out.println(String.format("%.10f %.0f %.0f %.0f %s", 0.1, 0.5, 1.5, 2.5, 1e21) + String.format("%d %d", new BigInteger("123456789012345678901234567890"), Long.MIN_VALUE));
        for (double d : new double[] {0.1, 1.0 / 3, 100, 1e7, 1.0E-3, 9.999e-4, 123456789.125, 1e23, 4.9e-324, 1.7976931348623157e308, 2.2250738585072014E-308, 0.30000000000000004})
            System.out.print(d + " " + (float) d + " ");
        System.out.println();
        for (String s : new String[] {"1", "-0", "1e400", "NaN", "0x1p3", " 2.5 ", "1f", ".5e-3", "123456789012345678901234567890", "4.9406564584124654e-324", "1.00000000000000011102230246251565"})
            System.out.print(Double.parseDouble(s) + " " + Float.parseFloat(s) + " ");
        System.out.println();
        for (String s : new String[] {"", "x", "1,5", "--1", "9999999999"}) {
            try { System.out.print(Integer.parseInt(s)); } catch (NumberFormatException e) { System.out.print("NFE "); }
            try { System.out.print(Double.parseDouble(s) + " "); } catch (NumberFormatException e) { System.out.print("nfe "); }
        }
        System.out.println();
        for (String f : new String[] {"%d", "%q", "%5", "%.2d", "%s %s"})
            try { System.out.println(String.format(f, "x")); } catch (IllegalFormatException e) { System.out.println(e.getClass().getSimpleName()); }
        System.out.println(Double.toHexString(1.1) + " " + Float.toHexString(-0.1f) + " " + Double.doubleToLongBits(Double.NaN) + " " + Float.floatToIntBits(1.1f) + " " + Double.compare(0.0, -0.0) + Double.valueOf(Double.NaN).equals(Double.NaN));
        System.out.println(Math.round(2.5) + " " + Math.round(-2.5) + " " + Math.round(0.49999999999999994) + " " + Math.rint(2.5) + " " + Math.floor(-1.1) + Math.ceil(-0.5) + " " + Math.floorDiv(-7, 2) + Math.floorMod(-7, 2) + " " + Math.hypot(3, 4) + Math.cbrt(27) + " " + Math.signum(-3.0) + Math.abs(Integer.MIN_VALUE));
        System.out.println(StrictMath.sin(1) + " " + StrictMath.cos(2) + " " + StrictMath.tan(0.5) + " " + StrictMath.exp(1.5) + " " + StrictMath.log(10) + " " + StrictMath.pow(2, 0.5) + " " + StrictMath.atan2(1, -1) + " " + StrictMath.sinh(1) + " " + StrictMath.log1p(1e-10) + " " + StrictMath.expm1(1e-5) + " " + StrictMath.log10(1000) + " " + StrictMath.asin(0.3) + " " + StrictMath.acos(0.3) + " " + StrictMath.IEEEremainder(5, 3));
        System.out.println(Math.ulp(1.0) + " " + Math.nextUp(1.0f) + " " + Math.scalb(1.5, 4) + " " + Math.getExponent(1024.5) + " " + Math.fma(2.0, 3.0, 4.0) + " " + Math.copySign(1.0, -0.0) + " " + Math.toDegrees(Math.PI) + " " + Math.sqrt(2) + " " + Math.max(-0.0, 0.0) + Math.min(-0.0, 0.0));
        try { Math.addExact(Integer.MAX_VALUE, 1); } catch (ArithmeticException e) { System.out.println(e.getMessage()); }
        try { Math.toIntExact(1L << 40); } catch (ArithmeticException e) { System.out.println(e.getMessage()); }
    }
}
