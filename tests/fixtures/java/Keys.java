import java.math.BigInteger;
import java.security.*;
import java.security.interfaces.*;
import java.security.spec.*;
import java.util.*;
import javax.crypto.Cipher;
import javax.crypto.KeyAgreement;
import javax.crypto.spec.OAEPParameterSpec;
import javax.crypto.spec.PSource;

/** Key pairs, signatures, key agreement and the encodings of keys. */
public class Keys {
    static byte[] text = "The quick brown fox".getBytes();

    static void signatures(KeyPair pair, String... names) throws Exception {
        for (String name : names) {
            Signature s = Signature.getInstance(name);
            s.initSign(pair.getPrivate());
            s.update(text, 0, 5);
            s.update(text, 5, text.length - 5);
            byte[] made = s.sign();
            s.initVerify(pair.getPublic());
            s.update(text);
            boolean good = s.verify(made);
            s.initVerify(pair.getPublic());
            s.update(text, 1, 5);
            boolean other = s.verify(made);
            System.out.println(name + " " + good + " " + other);
        }
    }

    static void rsa() throws Exception {
        KeyPairGenerator g = KeyPairGenerator.getInstance("RSA");
        g.initialize(1024);
        KeyPair pair = g.generateKeyPair();
        RSAPublicKey pub = (RSAPublicKey) pair.getPublic();
        RSAPrivateCrtKey priv = (RSAPrivateCrtKey) pair.getPrivate();
        System.out.println(pub.getModulus().bitLength() + " " + pub.getPublicExponent() + " " + pub.getAlgorithm()
                + " " + pub.getFormat() + " " + priv.getFormat());
        System.out.println(priv.getPrimeP().multiply(priv.getPrimeQ()).equals(pub.getModulus()));
        BigInteger p1 = priv.getPrimeP().subtract(BigInteger.ONE);
        System.out.println(priv.getPrivateExponent().mod(p1).equals(priv.getPrimeExponentP()) + " "
                + priv.getCrtCoefficient().multiply(priv.getPrimeQ()).mod(priv.getPrimeP()));
        signatures(pair, "MD5withRSA", "SHA1withRSA", "SHA256withRSA", "SHA384withRSA", "SHA512withRSA");

        KeyFactory f = KeyFactory.getInstance("RSA");
        PublicKey again = f.generatePublic(new X509EncodedKeySpec(pub.getEncoded()));
        PrivateKey secret = f.generatePrivate(new PKCS8EncodedKeySpec(priv.getEncoded()));
        System.out.println(again.equals(pub) + " " + secret.equals(priv) + " " + (again.hashCode() == pub.hashCode()));
        RSAPrivateKeySpec spec = new RSAPrivateKeySpec(priv.getModulus(), priv.getPrivateExponent());
        signatures(new KeyPair(pub, f.generatePrivate(spec)), "SHA256withRSA");
        RSAPublicKeySpec publicSpec = f.getKeySpec(pub, RSAPublicKeySpec.class);
        System.out.println(publicSpec.getModulus().equals(pub.getModulus()));

        for (String name : new String[] {"RSA/ECB/PKCS1Padding", "RSA/ECB/OAEPWithSHA-1AndMGF1Padding", "RSA/ECB/OAEPWithSHA-256AndMGF1Padding"}) {
            Cipher c = Cipher.getInstance(name);
            c.init(Cipher.ENCRYPT_MODE, pub);
            byte[] sealed = c.doFinal(text);
            c.init(Cipher.DECRYPT_MODE, priv);
            System.out.println(name + " " + sealed.length + " " + new String(c.doFinal(sealed)));
        }
        Cipher c = Cipher.getInstance("RSA/ECB/OAEPPadding");
        c.init(Cipher.ENCRYPT_MODE, pub, new OAEPParameterSpec("SHA-256", "MGF1", MGF1ParameterSpec.SHA1, new PSource.PSpecified(new byte[] {1, 2})));
        byte[] sealed = c.doFinal(text);
        c.init(Cipher.DECRYPT_MODE, priv, new OAEPParameterSpec("SHA-256", "MGF1", MGF1ParameterSpec.SHA1, new PSource.PSpecified(new byte[] {1, 2})));
        System.out.println(new String(c.doFinal(sealed)));
        try {
            Cipher big = Cipher.getInstance("RSA/ECB/PKCS1Padding");
            big.init(Cipher.ENCRYPT_MODE, pub);
            big.doFinal(new byte[118]);
        } catch (GeneralSecurityException e) {
            System.out.println("too long");
        }
    }

    static void fixed() throws Exception {
        // A key that is always the same gives a signature that is always the same.
        BigInteger p = BigInteger.valueOf(3).shiftLeft(510).nextProbablePrime();
        BigInteger q = p.add(BigInteger.ONE.shiftLeft(500)).nextProbablePrime();
        BigInteger e = BigInteger.valueOf(65537), n = p.multiply(q);
        BigInteger phi = p.subtract(BigInteger.ONE).multiply(q.subtract(BigInteger.ONE));
        BigInteger d = e.modInverse(phi);
        System.out.println(p.isProbablePrime(50) + " " + q);
        KeyFactory f = KeyFactory.getInstance("RSA");
        PrivateKey k = f.generatePrivate(new RSAPrivateCrtKeySpec(n, e, d, p, q, d.mod(p.subtract(BigInteger.ONE)),
                d.mod(q.subtract(BigInteger.ONE)), q.modInverse(p)));
        for (String name : new String[] {"SHA1withRSA", "SHA256withRSA"}) {
            Signature s = Signature.getInstance(name);
            s.initSign(k);
            s.update(text);
            System.out.println(new BigInteger(1, s.sign()).toString(16));
        }
        System.out.println(Base64.getEncoder().encodeToString(f.generatePublic(new RSAPublicKeySpec(n, e)).getEncoded()));
    }

    static void curves() throws Exception {
        for (String name : new String[] {"secp256r1", "secp384r1", "secp521r1"}) {
            KeyPairGenerator g = KeyPairGenerator.getInstance("EC");
            g.initialize(new ECGenParameterSpec(name));
            KeyPair a = g.generateKeyPair(), b = g.generateKeyPair();
            ECPublicKey pub = (ECPublicKey) a.getPublic();
            ECParameterSpec spec = pub.getParams();
            System.out.println(name + " " + spec.getOrder().toString(16) + " " + spec.getCofactor() + " " + spec.getCurve().getField().getFieldSize());
            System.out.println(spec.getCurve().getA().toString(16) + " " + spec.getCurve().getB().toString(16));
            System.out.println(spec.getGenerator().getAffineX().toString(16) + " " + spec.getGenerator().getAffineY().toString(16));
            signatures(a, "SHA1withECDSA", "SHA256withECDSA", "SHA512withECDSA");
            KeyAgreement one = KeyAgreement.getInstance("ECDH"), two = KeyAgreement.getInstance("ECDH");
            one.init(a.getPrivate());
            one.doPhase(b.getPublic(), true);
            two.init(b.getPrivate());
            two.doPhase(a.getPublic(), true);
            byte[] shared = one.generateSecret();
            System.out.println(shared.length + " " + Arrays.equals(shared, two.generateSecret()));
            KeyFactory f = KeyFactory.getInstance("EC");
            PublicKey again = f.generatePublic(new X509EncodedKeySpec(pub.getEncoded()));
            PrivateKey secret = f.generatePrivate(new PKCS8EncodedKeySpec(a.getPrivate().getEncoded()));
            System.out.println(again.equals(pub) + " " + pub.getEncoded().length);
            PublicKey fromPoint = f.generatePublic(new ECPublicKeySpec(pub.getW(), spec));
            PrivateKey fromNumber = f.generatePrivate(new ECPrivateKeySpec(((ECPrivateKey) a.getPrivate()).getS(), spec));
            signatures(new KeyPair(fromPoint, fromNumber), "SHA256withECDSA");
            signatures(new KeyPair(again, secret), "SHA256withECDSA");
        }
    }

    public static void main(String[] args) throws Exception {
        rsa();
        fixed();
        curves();
    }
}
