import java.math.*;
import java.util.*;

/** `BigDecimal` with each rounding, and large integers in number theory. */
public class Decimals {
    static String t(java.util.function.Supplier<Object> s) { try { return "" + s.get(); } catch (ArithmeticException | NumberFormatException e) { return e.getClass().getSimpleName(); } }

    public static void main(String[] args) {
        BigDecimal a = new BigDecimal("123.4565"), b = new BigDecimal("-0.0075"), c = new BigDecimal("1E+5");
        for (RoundingMode m : RoundingMode.values()) System.out.print(m + "=" + t(() -> a.setScale(3, m)) + "," + t(() -> b.setScale(3, m)) + "," + t(() -> a.divide(new BigDecimal(7), m)) + "," + t(() -> new BigDecimal("2.5").setScale(0, m)) + " ");
        System.out.println();
        System.out.println(a.add(b) + " " + a.subtract(b) + " " + a.multiply(b) + " " + a.pow(3) + " " + a.negate() + " " + b.abs() + " " + a.scale() + a.precision() + " " + a.unscaledValue() + " " + c + " " + c.toPlainString() + " " + c.toEngineeringString() + " " + c.scale() + " " + c.stripTrailingZeros() + " " + new BigDecimal("100.00").stripTrailingZeros());
        System.out.println(t(() -> BigDecimal.ONE.divide(new BigDecimal(3))) + " " + BigDecimal.ONE.divide(new BigDecimal(3), MathContext.DECIMAL32) + " " + BigDecimal.ONE.divide(new BigDecimal(3), MathContext.DECIMAL128) + " " + new BigDecimal(2).sqrt(new MathContext(60)) + " " + new BigDecimal("1234567.891").round(new MathContext(4)) + " " + new BigDecimal("10").divide(new BigDecimal("4")) + " " + a.remainder(new BigDecimal("0.7")) + " " + Arrays.toString(a.divideAndRemainder(new BigDecimal("5"))));
        System.out.println(new BigDecimal(0.1) + " " + BigDecimal.valueOf(0.1) + " " + new BigDecimal("1.0").equals(new BigDecimal("1.00")) + new BigDecimal("1.0").compareTo(new BigDecimal("1.00")) + " " + new BigDecimal("1.0").hashCode() + " " + new BigDecimal("12345678901234567890.5").longValue() + " " + new BigDecimal("1e400").doubleValue() + " " + new BigDecimal("0.1").floatValue() + " " + t(() -> new BigDecimal("1.5").intValueExact()) + " " + t(() -> new BigDecimal("x")) + " " + new BigDecimal("12.34e-5") + " " + new BigDecimal("12.34e-9") + " " + BigDecimal.TEN.movePointLeft(3) + BigDecimal.TEN.scaleByPowerOfTen(3) + " " + a.toBigInteger() + " " + a.min(b) + a.max(b) + a.signum() + b.signum() + " " + a.ulp());
        BigDecimal pi = BigDecimal.ZERO, k16 = BigDecimal.ONE;
        MathContext mc = new MathContext(50);
        for (int k = 0; k < 45; k++) { BigDecimal k8 = BigDecimal.valueOf(8L * k); pi = pi.add(new BigDecimal(4).divide(k8.add(BigDecimal.ONE), mc).subtract(new BigDecimal(2).divide(k8.add(new BigDecimal(4)), mc)).subtract(BigDecimal.ONE.divide(k8.add(new BigDecimal(5)), mc)).subtract(BigDecimal.ONE.divide(k8.add(new BigDecimal(6)), mc)).divide(k16, mc), mc); k16 = k16.multiply(new BigDecimal(16)); }
        System.out.println(pi.round(new MathContext(45)));
        BigInteger p = new BigInteger("170141183460469231731687303715884105727"), x = new BigInteger("-123456789012345678901234567890");
        System.out.println(p.isProbablePrime(20) + " " + p.bitLength() + " " + p.nextProbablePrime() + " " + x.modPow(p.subtract(BigInteger.TWO), p) + " " + x.mod(p).modInverse(p) + " " + x.gcd(new BigInteger("9876543210")) + " " + p.sqrt() + " " + t(() -> x.modInverse(BigInteger.TEN)));
        System.out.println(x.shiftLeft(70) + " " + x.shiftRight(40) + " " + x.and(p) + " " + x.or(p) + " " + x.xor(p) + " " + x.not() + " " + x.andNot(p) + " " + x.testBit(5) + x.setBit(200).bitLength() + " " + x.flipBit(0) + " " + x.bitCount() + x.getLowestSetBit() + " " + x.signum());
        System.out.println(x.toString(36) + " " + new BigInteger("zz", 36) + " " + Arrays.toString(x.toByteArray()) + " " + new BigInteger(1, new byte[] {-1, 2}) + " " + new BigInteger(new byte[] {-1, 2}) + " " + x.hashCode() + " " + x.longValue() + " " + x.intValue() + " " + x.doubleValue() + " " + t(() -> x.longValueExact()) + " " + Arrays.toString(x.divideAndRemainder(new BigInteger("987654321"))));
        BigInteger f = BigInteger.ONE;
        for (int i = 2; i <= 300; i++) f = f.multiply(BigInteger.valueOf(i));
        BigInteger g = f;
        for (int i = 2; i <= 299; i++) g = g.divide(BigInteger.valueOf(i));
        System.out.println(f.toString().length() + " " + f.mod(new BigInteger("1000000007")) + " " + g + " " + f.toString().hashCode() + " " + f.pow(3).bitLength() + " " + f.multiply(f).subtract(f.pow(2)).signum());
    }
}
