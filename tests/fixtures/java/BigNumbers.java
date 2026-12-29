import java.math.*;
import java.util.*;

/** `BigInteger` and `BigDecimal`. */
public class BigNumbers {
    public static void main(String[] args) {
        BigInteger a = new BigInteger("123456789012345678901234567890123456789"), b = new BigInteger("-987654321098765432109876543210"), z = BigInteger.ZERO;
        System.out.println(a.add(b) + " " + a.subtract(b) + " " + a.multiply(b) + " " + a.divide(b) + " " + a.mod(b.negate()) + " " + a.remainder(b));
        System.out.println(Arrays.toString(a.divideAndRemainder(b)) + a.pow(5) + " " + a.gcd(b) + " " + a.signum() + b.signum() + z.signum());
        BigInteger m = BigInteger.ONE.shiftLeft(127).subtract(BigInteger.ONE);
        System.out.println(a.modPow(b.abs(), m) + " " + a.modInverse(m) + " " + m.isProbablePrime(20) + " " + a.isProbablePrime(20) + " " + BigInteger.valueOf(100).nextProbablePrime());
        System.out.println(a.and(b) + " " + a.or(b) + " " + a.xor(b) + " " + b.not() + " " + b.shiftRight(7) + " " + b.shiftLeft(70) + " " + a.bitLength() + a.bitCount() + " " + a.testBit(5) + a.setBit(200) + a.clearBit(0) + a.flipBit(3) + a.getLowestSetBit());
        System.out.println(a.toString(36) + " " + new BigInteger("zz", 36) + " " + new BigInteger("-ff", 16) + " " + Arrays.toString(b.toByteArray()) + " " + new BigInteger(new byte[] {-1, 0, 1}) + new BigInteger(1, new byte[] {-1, 0}));
        System.out.println(a.longValue() + " " + a.intValue() + " " + a.doubleValue() + " " + a.floatValue() + " " + a.hashCode() + " " + a.compareTo(b) + a.equals(new BigInteger(a.toString())) + a.max(b).equals(a) + " " + a.sqrt());
        BigInteger f = BigInteger.ONE; for (int i = 2; i <= 200; i++) f = f.multiply(BigInteger.valueOf(i)); System.out.println(f + " " + f.toString().length());
        BigInteger x = BigInteger.ONE, y = BigInteger.ONE; for (int i = 0; i < 1000; i++) { BigInteger t = x.add(y); x = y; y = t; } System.out.println(y);
        for (String s : new String[] {"1.10", "-0.000123", "1E+5", "123.456e-3", "0", "0.00"}) { BigDecimal d = new BigDecimal(s); System.out.print(d + " " + d.toPlainString() + " " + d.toEngineeringString() + " " + d.scale() + d.precision() + d.stripTrailingZeros() + d.unscaledValue() + "; "); }
        System.out.println();
        BigDecimal p = new BigDecimal("10"), q = new BigDecimal("3");
        System.out.println(p.divide(q, 20, RoundingMode.HALF_UP) + " " + p.divide(q, MathContext.DECIMAL32) + " " + p.divide(new BigDecimal("4")) + " " + p.remainder(q) + " " + p.divideToIntegralValue(q) + " " + p.multiply(new BigDecimal("0.10")) + " " + p.pow(3) + p.negate() + " " + new BigDecimal("2").sqrt(new MathContext(30)));
        try { p.divide(q); } catch (ArithmeticException e) { System.out.println(e.getMessage()); }
        for (RoundingMode r : RoundingMode.values()) if (r != RoundingMode.UNNECESSARY) { StringBuilder s = new StringBuilder(r + ":"); for (String v : new String[] {"5.5", "2.5", "1.6", "1.1", "-1.1", "-2.5", "-5.5"}) s.append(' ').append(new BigDecimal(v).setScale(0, r)); System.out.println(s); }
        System.out.println(new BigDecimal(0.1) + " " + BigDecimal.valueOf(0.1) + " " + new BigDecimal("1.0").equals(new BigDecimal("1.00")) + new BigDecimal("1.0").compareTo(new BigDecimal("1.00")) + " " + new BigDecimal("1.0").hashCode() + " " + new BigDecimal("123.45").movePointLeft(4) + new BigDecimal("1e3").intValueExact() + " " + new BigDecimal("12.99").toBigInteger());
        System.out.println(new BigInteger(200, new Random(3)) + " " + BigInteger.probablePrime(40, new Random(3)).isProbablePrime(50));
    }
}
