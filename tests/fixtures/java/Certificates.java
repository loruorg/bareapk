import java.io.*;
import java.security.*;
import java.security.cert.*;
import java.util.*;
import javax.security.auth.x500.X500Principal;

/** Reading and checking certificates, bundles of them and lists of revoked ones. The certificates are for this test. */
public class Certificates {
    static final String RSA =
            "-----BEGIN CERTIFICATE-----\n"
            + "MIID4zCCAsugAwIBAgIIcdGAVWmyQBEwDQYJKoZIhvcNAQELBQAwVDELMAkGA1UE\n"
            + "BhMCVVMxFjAUBgNVBAoTDUV4YW1wbGUsIEluYy4xGjALBgNVBAcTBFRvd24wCwYD\n"
            + "VQQLEwRVbml0MREwDwYDVQQDEwh0ZXN0IHJzYTAeFw0yNDAxMDEyMzA0MDVaFw00\n"
            + "MzEyMjcyMzA0MDVaMFQxCzAJBgNVBAYTAlVTMRYwFAYDVQQKEw1FeGFtcGxlLCBJ\n"
            + "bmMuMRowCwYDVQQHEwRUb3duMAsGA1UECxMEVW5pdDERMA8GA1UEAxMIdGVzdCBy\n"
            + "c2EwggEiMA0GCSqGSIb3DQEBAQUAA4IBDwAwggEKAoIBAQDUFGRB/I7zMM9ayH0u\n"
            + "hiNExajcC5vMuW0BVsUZ7g6xVYbbPS4yjiaQt7AMpnsTxQ4UJx+mdUsSZpgAKwqX\n"
            + "AGetBiD8u8sydpKCVuarfB4o90rwL4MMWWI11tzx2YUImZQXYgdiXpNG1f2dgNje\n"
            + "hFzrlHWlAve8QeMWCPyy0LZjOYyslZvna4atbPY2p24FOAa62zsyQwgEq0cEpDj9\n"
            + "FmRgl4FF/io6y7HiiCStz+MH6TQqBTD6NzPeSGR3gDNH/FhwdOKcsL6ZenYVur+s\n"
            + "i6DkdNqfRs3NUSrky02UjB9gXSfICXV6+nonXfrCsxYlyYdxvpSb5IfJ8xiAn8N0\n"
            + "abUNAgMBAAGjgbgwgbUwHQYDVR0OBBYEFEOXB+hPTnHU2aTFXhHPzR2iyyhGMA4G\n"
            + "A1UdDwEB/wQEAwIChDBRBgNVHREESjBIggtleGFtcGxlLmNvbYINKi5leGFtcGxl\n"
            + "LmNvbYcECgECA4ENYUBleGFtcGxlLmNvbYYVaHR0cHM6Ly9leGFtcGxlLmNvbS94\n"
            + "MBIGA1UdEwEB/wQIMAYBAf8CAQIwHQYDVR0lBBYwFAYIKwYBBQUHAwEGCCsGAQUF\n"
            + "BwMCMA0GCSqGSIb3DQEBCwUAA4IBAQALxM/TM0Cm6DEZyI7QgHM7AjrOpg7voToB\n"
            + "XDQb+CHOCZFJD4wBYEIwIbQ4Rk6Qqcj5ACEyeJhg8wxo7ncayfwyRydM2fhl5C8L\n"
            + "sjSqHJGhDG+U3BPD0ZNdusGRUc3KubejlgzWzXRqSChVRHusWepZY15EGgEu887V\n"
            + "J+wDnGc9makeyWjVbHSQdaBCZ4NHAKXD6qyBT9s48cZxvE2JoFW2kpAvu/c2ktbp\n"
            + "7s0oXj9SOTouTuah29SGd63vl9V6dHPj9PVX/vt5WecS6ICR/pK75rjx1QEY+ecV\n"
            + "eICjj3EgcDr1B85h7FN64SfPcr4tQAXmfJkU0ZB7Oh9lqsv7X3ek\n"
            + "-----END CERTIFICATE-----\n";

    static final String EC =
            "-----BEGIN CERTIFICATE-----\n"
            + "MIICVTCCAfugAwIBAgIIIcpN9ma2DLwwCgYIKoZIzj0EAwIwUzELMAkGA1UEBhMC\n"
            + "VVMxFjAUBgNVBAoTDUV4YW1wbGUsIEluYy4xGjALBgNVBAcTBFRvd24wCwYDVQQL\n"
            + "EwRVbml0MRAwDgYDVQQDEwd0ZXN0IGVjMB4XDTI0MDEwMTIzMDQwNVoXDTQzMTIy\n"
            + "NzIzMDQwNVowUzELMAkGA1UEBhMCVVMxFjAUBgNVBAoTDUV4YW1wbGUsIEluYy4x\n"
            + "GjALBgNVBAcTBFRvd24wCwYDVQQLEwRVbml0MRAwDgYDVQQDEwd0ZXN0IGVjMFkw\n"
            + "EwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE+xxSFl55c5tp3KaUaMtFAGQWSPNhKmax\n"
            + "iwrwACm2TmgV8yXmkdGqppN8Rx/kMukWLMO6z5DxgogGogYy361VEqOBuDCBtTAd\n"
            + "BgNVHQ4EFgQU23sj5cxikqE49LLaGmIGhxF6MrYwDgYDVR0PAQH/BAQDAgKEMFEG\n"
            + "A1UdEQRKMEiCC2V4YW1wbGUuY29tgg0qLmV4YW1wbGUuY29thwQKAQIDgQ1hQGV4\n"
            + "YW1wbGUuY29thhVodHRwczovL2V4YW1wbGUuY29tL3gwEgYDVR0TAQH/BAgwBgEB\n"
            + "/wIBAjAdBgNVHSUEFjAUBggrBgEFBQcDAQYIKwYBBQUHAwIwCgYIKoZIzj0EAwID\n"
            + "SAAwRQIhAJUnGzUkcFotxCuLaA7voV6lgCLMZPDnmJLZ3H+0CCDzAiA25M+GpUlB\n"
            + "0/pYkiBUFxJHR1zbEFxkqmENAIADHKuYCg==\n"
            + "-----END CERTIFICATE-----\n";

    static final String LEAF =
            "-----BEGIN CERTIFICATE-----\n"
            + "MIIBwzCCAWmgAwIBAgIIBmtM3HxKScYwCgYIKoZIzj0EAwMwUzELMAkGA1UEBhMC\n"
            + "VVMxFjAUBgNVBAoTDUV4YW1wbGUsIEluYy4xGjALBgNVBAcTBFRvd24wCwYDVQQL\n"
            + "EwRVbml0MRAwDgYDVQQDEwd0ZXN0IGVjMB4XDTI0MDEzMTIwMDAwMFoXDTM0MDEy\n"
            + "ODIwMDAwMFowGzEZMBcGA1UEAxMQbGVhZi5leGFtcGxlLmNvbTBZMBMGByqGSM49\n"
            + "AgEGCCqGSM49AwEHA0IABFi6z6osIv2iiEhRrR/gr7X2YkDuoDQsrTo0C+zPGeS6\n"
            + "ztkjytHwvPpcqsDzVG8Ikh2WGR4wTDfshQ7ilZrjnAejXzBdMB0GA1UdDgQWBBSl\n"
            + "zpbBv++VE9vGhBIMtGy5Hk2FeTAbBgNVHREEFDASghBsZWFmLmV4YW1wbGUuY29t\n"
            + "MB8GA1UdIwQYMBaAFNt7I+XMYpKhOPSy2hpiBocRejK2MAoGCCqGSM49BAMDA0gA\n"
            + "MEUCIQC+R2ikKdS+Zs9obZzr6hDWOg8Cwt+iExYxOFQA0VVx5wIgHEUtRjzN+whd\n"
            + "XnEWYCIvaelrH2xqXkeXuw9cSdMZq7Q=\n"
            + "-----END CERTIFICATE-----\n";

    static final String PSS =
            "-----BEGIN CERTIFICATE-----\n"
            + "MIIDsTCCAmWgAwIBAgIIY9W3JtiJoRMwQQYJKoZIhvcNAQEKMDSgDzANBglghkgB\n"
            + "ZQMEAgIFAKEcMBoGCSqGSIb3DQEBCDANBglghkgBZQMEAgIFAKIDAgEwMFQxCzAJ\n"
            + "BgNVBAYTAlVTMRYwFAYDVQQKEw1FeGFtcGxlLCBJbmMuMRowCwYDVQQHEwRUb3du\n"
            + "MAsGA1UECxMEVW5pdDERMA8GA1UEAxMIdGVzdCBwc3MwHhcNMjQwMTAxMjMwNDA1\n"
            + "WhcNNDMxMjI3MjMwNDA1WjBUMQswCQYDVQQGEwJVUzEWMBQGA1UEChMNRXhhbXBs\n"
            + "ZSwgSW5jLjEaMAsGA1UEBxMEVG93bjALBgNVBAsTBFVuaXQxETAPBgNVBAMTCHRl\n"
            + "c3QgcHNzMIIBIDALBgkqhkiG9w0BAQoDggEPADCCAQoCggEBAMgsT7XzrvdRRlbS\n"
            + "OnMuGqZL9+j3x8u7JXnTXXHYrWi+vg7Y9fvfohYc4VsyZWhfKUsU2fWLMfgUS1bs\n"
            + "L1RFHpmfTXOTN0/VJTw0rRaTfoawr3AahFHjXDncRqBwKTouq2G3iVC1EHZCY2lE\n"
            + "u/Q9+VD85CWUotDNSde2+rsSWWX6scQ1J6uGyGOcbfrjZ+OhVJm4t86ZYCumUp/1\n"
            + "BOJk84VwZzl/75hUJARDbGSpPbAlUFkMbDkOFZXhVrvwq/63NMF23ecDmidRRVg9\n"
            + "07+wSXptJ6Vnapbl8mwQ5t5z1MrvmWnewzJisGxcJIgHZT5TzaFIuRhQ8d406uQF\n"
            + "RkXTnLkCAwEAAaMhMB8wHQYDVR0OBBYEFDATzBb7JwBm60OTV2E8sWgDyjLSMEEG\n"
            + "CSqGSIb3DQEBCjA0oA8wDQYJYIZIAWUDBAICBQChHDAaBgkqhkiG9w0BAQgwDQYJ\n"
            + "YIZIAWUDBAICBQCiAwIBMAOCAQEANFdkOarajYwrESx5Pto9dmNFK9g5m/3FPwUg\n"
            + "TeXBY18R00Rzc2cnSidRN+YH7Z4EPWO2/xQur4b8UR4lkuSioStEbEX9surAYhmo\n"
            + "oHaWBikmg6AgWgJLxnVY1URrTjscaZax8QPU2ng/ef3+5mwFPCo2IdXtXr50uuAW\n"
            + "R0sTmgWm3lbhbWkgcpfherKeE60YS4qURUTerlMhi7XGgh3DviwHYv2wsvVy4Lxa\n"
            + "jm8hM1XTjIbRShkYH7dSnDhVb8v+x4qbpaXl2KELw4YYk10YCuCUHsH6TCz4I9Fu\n"
            + "33jYzG+5iRjrW7Sy16VHKsR5BXJsWH/Q8cnlDDUp2aCobnqgGA==\n"
            + "-----END CERTIFICATE-----\n";

    static final String BUNDLE =
            "-----BEGIN PKCS7-----\n"
            + "MIIETQYJKoZIhvcNAQcCoIIEPjCCBDoCAQExADALBgkqhkiG9w0BBwGgggQgMIIC\n"
            + "VTCCAfugAwIBAgIIIcpN9ma2DLwwCgYIKoZIzj0EAwIwUzELMAkGA1UEBhMCVVMx\n"
            + "FjAUBgNVBAoTDUV4YW1wbGUsIEluYy4xGjALBgNVBAcTBFRvd24wCwYDVQQLEwRV\n"
            + "bml0MRAwDgYDVQQDEwd0ZXN0IGVjMB4XDTI0MDEwMTIzMDQwNVoXDTQzMTIyNzIz\n"
            + "MDQwNVowUzELMAkGA1UEBhMCVVMxFjAUBgNVBAoTDUV4YW1wbGUsIEluYy4xGjAL\n"
            + "BgNVBAcTBFRvd24wCwYDVQQLEwRVbml0MRAwDgYDVQQDEwd0ZXN0IGVjMFkwEwYH\n"
            + "KoZIzj0CAQYIKoZIzj0DAQcDQgAE+xxSFl55c5tp3KaUaMtFAGQWSPNhKmaxiwrw\n"
            + "ACm2TmgV8yXmkdGqppN8Rx/kMukWLMO6z5DxgogGogYy361VEqOBuDCBtTAdBgNV\n"
            + "HQ4EFgQU23sj5cxikqE49LLaGmIGhxF6MrYwDgYDVR0PAQH/BAQDAgKEMFEGA1Ud\n"
            + "EQRKMEiCC2V4YW1wbGUuY29tgg0qLmV4YW1wbGUuY29thwQKAQIDgQ1hQGV4YW1w\n"
            + "bGUuY29thhVodHRwczovL2V4YW1wbGUuY29tL3gwEgYDVR0TAQH/BAgwBgEB/wIB\n"
            + "AjAdBgNVHSUEFjAUBggrBgEFBQcDAQYIKwYBBQUHAwIwCgYIKoZIzj0EAwIDSAAw\n"
            + "RQIhAJUnGzUkcFotxCuLaA7voV6lgCLMZPDnmJLZ3H+0CCDzAiA25M+GpUlB0/pY\n"
            + "kiBUFxJHR1zbEFxkqmENAIADHKuYCjCCAcMwggFpoAMCAQICCAZrTNx8SknGMAoG\n"
            + "CCqGSM49BAMDMFMxCzAJBgNVBAYTAlVTMRYwFAYDVQQKEw1FeGFtcGxlLCBJbmMu\n"
            + "MRowCwYDVQQHEwRUb3duMAsGA1UECxMEVW5pdDEQMA4GA1UEAxMHdGVzdCBlYzAe\n"
            + "Fw0yNDAxMzEyMDAwMDBaFw0zNDAxMjgyMDAwMDBaMBsxGTAXBgNVBAMTEGxlYWYu\n"
            + "ZXhhbXBsZS5jb20wWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARYus+qLCL9oohI\n"
            + "Ua0f4K+19mJA7qA0LK06NAvszxnkus7ZI8rR8Lz6XKrA81RvCJIdlhkeMEw37IUO\n"
            + "4pWa45wHo18wXTAdBgNVHQ4EFgQUpc6Wwb/vlRPbxoQSDLRsuR5NhXkwGwYDVR0R\n"
            + "BBQwEoIQbGVhZi5leGFtcGxlLmNvbTAfBgNVHSMEGDAWgBTbeyPlzGKSoTj0stoa\n"
            + "YgaHEXoytjAKBggqhkjOPQQDAwNIADBFAiEAvkdopCnUvmbPaG2c6+oQ1joPAsLf\n"
            + "ohMWMThUANFVcecCIBxFLUY8zfsIXV5xFmAiL2npax9sal5Hl7sPXEnTGau0oQAx\n"
            + "AA==\n"
            + "-----END PKCS7-----\n";

    static final String REVOKED =
            "-----BEGIN X509 CRL-----\n"
            + "MIIBCjCBsTAKBggqhkjOPQQDAjBTMQswCQYDVQQGEwJVUzEWMBQGA1UEChMNRXhh\n"
            + "bXBsZSwgSW5jLjEaMAsGA1UEBxMEVG93bjALBgNVBAsTBFVuaXQxEDAOBgNVBAMT\n"
            + "B3Rlc3QgZWMXDTI2MTIzMDAwMjQzOVoXDTM2MTIyNzAwMjQzOVowMDASAgEFFw0y\n"
            + "NjEyMzAwMDI0MzlaMBoCCQCrVKmM6x8K0hcNMjYxMjMwMDAyNDM5WjAKBggqhkjO\n"
            + "PQQDAgNIADBFAiEA44XDzYXxBPXXMnZZD+a7iNmck3bCnQPjUrPnUzNZioMCIEWr\n"
            + "SMCUGswMQ15YGAkCGWaApfXDH4ifIrCpLOjKwwk6\n"
            + "-----END X509 CRL-----\n";

    static String hex(byte[] b) {
        if (b == null) return "null";
        StringBuilder s = new StringBuilder();
        for (byte x : b) s.append(String.format("%02x", x));
        return s.toString();
    }

    static X509Certificate read(String pem) throws Exception {
        return (X509Certificate) CertificateFactory.getInstance("X.509").generateCertificate(new ByteArrayInputStream(pem.getBytes()));
    }

    static void show(X509Certificate c) throws Exception {
        System.out.println(c.getSubjectX500Principal() + " | " + c.getIssuerX500Principal().getName() + " | "
                + c.getSubjectX500Principal().getName(X500Principal.CANONICAL));
        System.out.println(c.getVersion() + " " + c.getSerialNumber() + " " + c.getNotBefore().getTime() + " " + c.getNotAfter().getTime());
        System.out.println(c.getSigAlgOID() + " " + c.getPublicKey().getAlgorithm() + " " + hex(c.getPublicKey().getEncoded()).length());
        System.out.println(c.getBasicConstraints() + " " + Arrays.toString(c.getKeyUsage()) + " " + c.getExtendedKeyUsage());
        System.out.println(c.getCriticalExtensionOIDs() == null ? null : new TreeSet<>(c.getCriticalExtensionOIDs()));
        System.out.println(c.getNonCriticalExtensionOIDs() == null ? null : new TreeSet<>(c.getNonCriticalExtensionOIDs()));
        System.out.println(hex(c.getExtensionValue("2.5.29.19")) + " " + hex(c.getExtensionValue("1.2.3")) + " " + c.hasUnsupportedCriticalExtension());
        System.out.println(c.getSubjectAlternativeNames() + " " + c.getIssuerAlternativeNames());
        System.out.println(hex(MessageDigest.getInstance("SHA-256").digest(c.getEncoded())) + " " + hex(c.getSignature()).length() + " " + c.getTBSCertificate().length);
        System.out.println(c.getIssuerUniqueID() + " " + c.getSubjectUniqueID() + " " + c.getType());
    }

    static String tryTo(java.util.concurrent.Callable<?> f) {
        try {
            return "" + f.call();
        } catch (Exception e) {
            Class<?> c = e.getClass();
            while (!c.getName().startsWith("java")) c = c.getSuperclass();
            return c.getSimpleName();
        }
    }

    public static void main(String[] args) throws Exception {
        X509Certificate rsa = read(RSA), ec = read(EC), leaf = read(LEAF), pss = read(PSS);
        show(rsa);
        show(ec);
        show(leaf);
        System.out.println(pss.getSubjectX500Principal() + " " + pss.getSigAlgOID() + " " + pss.getVersion());

        rsa.verify(rsa.getPublicKey());
        ec.verify(ec.getPublicKey());
        leaf.verify(ec.getPublicKey());
        System.out.println(tryTo(() -> { leaf.verify(leaf.getPublicKey()); return "good"; }));
        System.out.println(tryTo(() -> { leaf.checkValidity(new Date(1720000000000L)); return "valid"; }));
        System.out.println(tryTo(() -> { leaf.checkValidity(new Date(0)); return "valid"; }));
        System.out.println(tryTo(() -> { leaf.checkValidity(new Date(3000000000000L)); return "valid"; }));
        System.out.println(rsa.equals(read(RSA)) + " " + rsa.equals(ec) + " " + (rsa.hashCode() == read(RSA).hashCode()));
        System.out.println(tryTo(() -> read("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n")));

        CertificateFactory f = CertificateFactory.getInstance("X.509");
        System.out.println(f.generateCertificate(new ByteArrayInputStream(rsa.getEncoded())).equals(rsa));
        Collection<? extends java.security.cert.Certificate> many = f.generateCertificates(new ByteArrayInputStream((RSA + EC + LEAF).getBytes()));
        System.out.println(many.size() + " " + new ArrayList<>(many).get(1).equals(ec));
        Collection<? extends java.security.cert.Certificate> bundle = f.generateCertificates(new ByteArrayInputStream(BUNDLE.getBytes()));
        System.out.println(bundle.size() + " " + bundle.contains(leaf) + " " + bundle.contains(ec));
        CertPath path = f.generateCertPath(List.of(leaf, ec));
        CertPath again = f.generateCertPath(new ByteArrayInputStream(path.getEncoded("PkiPath")), "PkiPath");
        System.out.println(path.getCertificates().size() + " " + again.getCertificates().equals(path.getCertificates()) + " " + path.getEncoded("PkiPath").length);
        CertPath seven = f.generateCertPath(new ByteArrayInputStream(path.getEncoded("PKCS7")), "PKCS7");
        System.out.println(seven.getCertificates().size());

        X509CRL crl = (X509CRL) f.generateCRL(new ByteArrayInputStream(REVOKED.getBytes()));
        System.out.println(crl.getIssuerX500Principal() + " " + crl.getVersion() + " " + crl.getSigAlgOID() + " " + crl.getThisUpdate().before(crl.getNextUpdate()));
        TreeSet<String> serials = new TreeSet<>();
        for (X509CRLEntry e : crl.getRevokedCertificates()) serials.add(e.getSerialNumber() + (e.hasExtensions() ? "+" : "-"));
        System.out.println(serials + " " + crl.isRevoked(leaf) + " " + (crl.getRevokedCertificate(new java.math.BigInteger("5")) != null));
        crl.verify(ec.getPublicKey());

        KeyStore store = KeyStore.getInstance("PKCS12");
        store.load(null, null);
        store.setCertificateEntry("ca", ec);
        KeyPairGenerator g = KeyPairGenerator.getInstance("EC");
        g.initialize(256);
        store.setKeyEntry("key", g.generateKeyPair().getPrivate(), "pw".toCharArray(), new java.security.cert.Certificate[] {leaf, ec});
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        store.store(out, "pw".toCharArray());
        KeyStore loaded = KeyStore.getInstance("PKCS12");
        loaded.load(new ByteArrayInputStream(out.toByteArray()), "pw".toCharArray());
        System.out.println(loaded.size() + " " + loaded.isKeyEntry("key") + " " + loaded.getCertificate("ca").equals(ec) + " " + loaded.getCertificateChain("key").length
                + " " + loaded.getKey("key", "pw".toCharArray()).getAlgorithm());
        System.out.println(tryTo(() -> { KeyStore bad = KeyStore.getInstance("PKCS12"); bad.load(new ByteArrayInputStream(out.toByteArray()), "no".toCharArray()); return "opened"; }));

        PKIXParameters params = new PKIXParameters(Set.of(new TrustAnchor(ec, null)));
        params.setRevocationEnabled(false);
        params.setDate(new Date(1720000000000L));
        PKIXCertPathValidatorResult result = (PKIXCertPathValidatorResult) CertPathValidator.getInstance("PKIX").validate(f.generateCertPath(List.of(leaf)), params);
        System.out.println(result.getTrustAnchor().getTrustedCert().equals(ec) + " " + result.getPublicKey().equals(leaf.getPublicKey()));
        params.setDate(new Date(3000000000000L));
        System.out.println(tryTo(() -> CertPathValidator.getInstance("PKIX").validate(f.generateCertPath(List.of(leaf)), params)));
    }
}
