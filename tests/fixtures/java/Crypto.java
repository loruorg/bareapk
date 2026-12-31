import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.security.*;
import java.security.spec.*;
import java.util.*;
import javax.crypto.*;
import javax.crypto.spec.*;

/** Digests, message authentication codes, ciphers and key derivation. */
public class Crypto {
    static String hex(byte[] b) {
        StringBuilder s = new StringBuilder();
        for (byte x : b) s.append(String.format("%02x", x));
        return s.toString();
    }

    static byte[] bytes(int n, int seed) {
        byte[] b = new byte[n];
        for (int i = 0; i < n; i++) b[i] = (byte) (seed + i * 7);
        return b;
    }

    static void digests() throws Exception {
        byte[] data = bytes(1000, 3);
        for (String name : new String[] {"MD5", "SHA-1", "SHA-224", "SHA-256", "SHA-384", "SHA-512"}) {
            MessageDigest d = MessageDigest.getInstance(name);
            System.out.println(name + " " + d.getDigestLength() + " " + hex(d.digest()));
            d.update(data, 0, 100);
            MessageDigest copy = (MessageDigest) d.clone();
            d.update(ByteBuffer.wrap(data, 100, 900));
            String whole = hex(d.digest());
            copy.update(data, 100, 900);
            System.out.println(whole + " " + whole.equals(hex(copy.digest())) + " " + whole.equals(hex(d.digest(data))));
            ByteBuffer direct = ByteBuffer.allocateDirect(1000);
            direct.put(data).flip();
            d.update(direct);
            System.out.println(whole.equals(hex(d.digest())) + " " + direct.remaining());
        }
        System.out.println(MessageDigest.isEqual(new byte[] {1, 2}, new byte[] {1, 2}));
        try {
            MessageDigest.getInstance("NOPE");
        } catch (NoSuchAlgorithmException e) {
            System.out.println("no such digest");
        }
    }

    static void macs() throws Exception {
        for (String name : new String[] {"HmacMD5", "HmacSHA1", "HmacSHA224", "HmacSHA256", "HmacSHA384", "HmacSHA512"}) {
            for (int key : new int[] {1, 20, 200}) {
                Mac m = Mac.getInstance(name);
                m.init(new SecretKeySpec(bytes(key, 9), name));
                m.update(bytes(77, 1));
                m.update((byte) 5);
                System.out.println(name + " " + key + " " + hex(m.doFinal()) + " " + hex(m.doFinal(bytes(3, 3))).length());
            }
        }
    }

    static String error(Exception e) {
        for (Class<?> c = e.getClass(); ; c = c.getSuperclass()) {
            if (c.getName().startsWith("java")) return c.getSimpleName();
        }
    }

    static void ciphers() throws Exception {
        String[][] all = {
            {"AES/ECB/PKCS5Padding", "16", "0"}, {"AES/ECB/NoPadding", "32", "0"},
            {"AES/CBC/PKCS5Padding", "16", "16"}, {"AES/CBC/PKCS5Padding", "24", "16"},
            {"AES/CBC/PKCS5Padding", "32", "16"}, {"AES/CBC/NoPadding", "16", "16"},
            {"AES/CTR/NoPadding", "16", "16"}, {"AES/CTR/NoPadding", "32", "16"},
            {"DESede/CBC/PKCS5Padding", "24", "8"}, {"RC4", "16", "0"},
        };
        for (String[] c : all) {
            String algorithm = c[0].split("/")[0];
            byte[] raw = bytes(Integer.parseInt(c[1]), 40);
            if (algorithm.equals("DESede")) for (int i = 0; i < raw.length; i++) raw[i] ^= 1;
            SecretKeySpec key = new SecretKeySpec(raw, algorithm);
            int iv = Integer.parseInt(c[2]);
            IvParameterSpec spec = iv == 0 ? null : new IvParameterSpec(bytes(iv, 80));
            for (int n : new int[] {0, 16, 48, 100}) {
                Cipher e = Cipher.getInstance(c[0]);
                e.init(Cipher.ENCRYPT_MODE, key, spec);
                byte[] data = bytes(n, n);
                byte[] sealed;
                try {
                    sealed = e.doFinal(data);
                } catch (GeneralSecurityException x) {
                    System.out.println(c[0] + " " + n + " " + error(x));
                    continue;
                }
                Cipher d = Cipher.getInstance(c[0]);
                d.init(Cipher.DECRYPT_MODE, key, spec);
                java.io.ByteArrayOutputStream out = new java.io.ByteArrayOutputStream();
                for (int i = 0; i < sealed.length; i += 7) {
                    byte[] part = d.update(sealed, i, Math.min(7, sealed.length - i));
                    if (part != null) out.write(part);
                }
                out.write(d.doFinal());
                System.out.println(c[0] + " " + c[1] + " " + n + " " + hex(sealed) + " " + Arrays.equals(data, out.toByteArray()));
            }
        }
        Cipher d = Cipher.getInstance("AES/CBC/PKCS5Padding");
        d.init(Cipher.DECRYPT_MODE, new SecretKeySpec(bytes(16, 1), "AES"), new IvParameterSpec(new byte[16]));
        System.out.println(d.getBlockSize() + " " + d.getAlgorithm() + " " + d.getIV().length);
        for (int n : new int[] {16, 17}) {
            try {
                d.doFinal(new byte[n]);
            } catch (GeneralSecurityException x) {
                System.out.println(error(x));
            }
        }
        try {
            d.init(Cipher.ENCRYPT_MODE, new SecretKeySpec(new byte[5], "AES"));
        } catch (GeneralSecurityException x) {
            System.out.println(error(x));
        }
    }

    static void sealedCiphers() throws Exception {
        for (String name : new String[] {"AES/GCM/NoPadding 16", "AES/GCM/NoPadding 32", "ChaCha20-Poly1305 32"}) {
            boolean chacha = name.startsWith("Cha");
            String[] parts = name.split(" ");
            String android = chacha ? "ChaCha20/Poly1305/NoPadding" : parts[0];
            SecretKeySpec key = new SecretKeySpec(bytes(Integer.parseInt(parts[1]), 5), chacha ? "ChaCha20" : "AES");
            AlgorithmParameterSpec spec = chacha ? new IvParameterSpec(bytes(12, 6)) : new GCMParameterSpec(128, bytes(12, 6));
            Cipher c;
            try {
                c = Cipher.getInstance(parts[0]);
            } catch (GeneralSecurityException e) {
                c = Cipher.getInstance(android);
            }
            c.init(Cipher.ENCRYPT_MODE, key, spec);
            c.updateAAD(bytes(13, 2));
            byte[] sealed = c.doFinal(bytes(50, 1));
            System.out.println(name + " " + hex(sealed));
            c.init(Cipher.DECRYPT_MODE, key, spec);
            c.updateAAD(bytes(13, 2));
            System.out.println(Arrays.equals(c.doFinal(sealed), bytes(50, 1)));
            sealed[3] ^= 1;
            c.init(Cipher.DECRYPT_MODE, key, spec);
            c.updateAAD(bytes(13, 2));
            try {
                c.doFinal(sealed);
                System.out.println("a changed text was accepted");
            } catch (AEADBadTagException e) {
                System.out.println("tag");
            }
        }
    }

    static void shortTags() throws Exception {
        SecretKeySpec key = new SecretKeySpec(bytes(16, 5), "AES");
        for (int bits : new int[] {96, 104, 112, 120, 128}) {
            GCMParameterSpec spec = new GCMParameterSpec(bits, bytes(12, 6));
            Cipher c = Cipher.getInstance("AES/GCM/NoPadding");
            c.init(Cipher.ENCRYPT_MODE, key, spec);
            System.out.print(c.getOutputSize(20) + " ");
            byte[] sealed = c.doFinal(bytes(20, 1));
            c.init(Cipher.DECRYPT_MODE, key, spec);
            System.out.println(hex(sealed) + " " + Arrays.equals(c.doFinal(sealed), bytes(20, 1)));
        }
    }

    static void derivation() throws Exception {
        for (String name : new String[] {"PBKDF2WithHmacSHA1", "PBKDF2WithHmacSHA256", "PBKDF2WithHmacSHA512"}) {
            SecretKeyFactory f = SecretKeyFactory.getInstance(name);
            byte[] k = f.generateSecret(new PBEKeySpec("pässword".toCharArray(), bytes(16, 0), 500, 256)).getEncoded();
            System.out.println(name + " " + hex(k));
        }
        KeyGenerator g = KeyGenerator.getInstance("AES");
        g.init(256);
        SecretKey k = g.generateKey();
        System.out.println(k.getAlgorithm() + " " + k.getFormat() + " " + k.getEncoded().length);
        SecureRandom r = new SecureRandom();
        byte[] a = new byte[32], b = new byte[32];
        r.nextBytes(a);
        r.nextBytes(b);
        System.out.println(Arrays.equals(a, b) + " " + (r.nextInt(10) < 10));
        System.out.println(UUID.nameUUIDFromBytes("name".getBytes(StandardCharsets.UTF_8)) + " " + UUID.randomUUID().version());
    }

    public static void main(String[] args) throws Exception {
        digests();
        macs();
        ciphers();
        sealedCiphers();
        shortTags();
        derivation();
    }
}
