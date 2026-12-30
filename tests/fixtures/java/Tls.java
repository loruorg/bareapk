import java.io.*;
import java.math.BigInteger;
import java.net.*;
import java.security.*;
import java.security.cert.*;
import java.security.cert.Certificate;
import java.text.SimpleDateFormat;
import java.util.*;
import javax.net.ssl.*;

/** TLS between two sides of one program, with certificates that it makes itself. */
public class Tls {
    static byte[] der(int tag, byte[]... parts) {
        ByteArrayOutputStream body = new ByteArrayOutputStream();
        for (byte[] p : parts) body.writeBytes(p);
        byte[] b = body.toByteArray();
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        out.write(tag);
        if (b.length < 128) {
            out.write(b.length);
        } else if (b.length < 256) {
            out.write(0x81);
            out.write(b.length);
        } else {
            out.write(0x82);
            out.write(b.length >> 8);
            out.write(b.length);
        }
        out.writeBytes(b);
        return out.toByteArray();
    }

    static byte[] oid(int... bytes) {
        byte[] b = new byte[bytes.length];
        for (int i = 0; i < b.length; i++) b[i] = (byte) bytes[i];
        return der(6, b);
    }

    static byte[] name(String cn) {
        return der(0x30, der(0x31, der(0x30, oid(0x55, 4, 3), der(0x0c, cn.getBytes()))));
    }

    static byte[] time(long t) {
        SimpleDateFormat f = new SimpleDateFormat("yyMMddHHmmss'Z'", Locale.ROOT);
        f.setTimeZone(TimeZone.getTimeZone("UTC"));
        return der(0x17, f.format(new Date(t)).getBytes());
    }

    static X509Certificate certificate(PublicKey key, String cn, String issuer, PrivateKey by, boolean ca) throws Exception {
        boolean rsa = by.getAlgorithm().equals("RSA");
        byte[] algorithm = rsa ? der(0x30, oid(0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 11), der(5)) : der(0x30, oid(0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2));
        long now = System.currentTimeMillis();
        byte[] basic = der(0x30, oid(0x55, 0x1d, 0x13), der(1, new byte[] {-1}), der(4, ca ? der(0x30, der(1, new byte[] {-1})) : der(0x30)));
        byte[] san = der(0x30, oid(0x55, 0x1d, 0x11), der(4, der(0x30, der(0x82, "localhost".getBytes()), der(0x87, new byte[] {127, 0, 0, 1}))));
        byte[] body = der(0x30, der(0xa0, der(2, new byte[] {2})), der(2, BigInteger.valueOf(now).toByteArray()), algorithm, name(issuer),
                der(0x30, time(now - 86400000L), time(now + 86400000L)), name(cn), key.getEncoded(), der(0xa3, der(0x30, basic, san)));
        Signature s = Signature.getInstance(rsa ? "SHA256withRSA" : "SHA256withECDSA");
        s.initSign(by);
        s.update(body);
        byte[] whole = der(0x30, body, algorithm, der(3, new byte[1], s.sign()));
        return (X509Certificate) CertificateFactory.getInstance("X.509").generateCertificate(new ByteArrayInputStream(whole));
    }

    static KeyPair pair(String algorithm, int size) throws Exception {
        KeyPairGenerator g = KeyPairGenerator.getInstance(algorithm);
        g.initialize(size);
        return g.generateKeyPair();
    }

    static SSLContext context(KeyPair own, Certificate[] chain, X509Certificate trusted) throws Exception {
        KeyManager[] keys = null;
        if (own != null) {
            KeyStore store = KeyStore.getInstance(KeyStore.getDefaultType());
            store.load(null, null);
            store.setKeyEntry("own", own.getPrivate(), new char[0], chain);
            KeyManagerFactory f = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm());
            f.init(store, new char[0]);
            keys = f.getKeyManagers();
        }
        KeyStore store = KeyStore.getInstance(KeyStore.getDefaultType());
        store.load(null, null);
        store.setCertificateEntry("ca", trusted);
        TrustManagerFactory f = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm());
        f.init(store);
        SSLContext c = SSLContext.getInstance("TLS");
        c.init(keys, f.getTrustManagers(), null);
        return c;
    }

    interface Client { void run(SSLSocket s) throws Exception; }

    static void talk(String title, SSLContext server, SSLContext client, String protocol, boolean needAuth, Client run) throws Exception {
        try (SSLServerSocket listen = (SSLServerSocket) server.getServerSocketFactory().createServerSocket(0, 5, InetAddress.getLoopbackAddress())) {
            listen.setNeedClientAuth(needAuth);
            String[] seen = new String[1];
            Thread t = new Thread(() -> {
                try (SSLSocket s = (SSLSocket) listen.accept()) {
                    s.setSoTimeout(60_000);
                    DataInputStream in = new DataInputStream(s.getInputStream());
                    DataOutputStream out = new DataOutputStream(s.getOutputStream());
                    int n = in.readInt();
                    byte[] data = new byte[n];
                    in.readFully(data);
                    out.writeInt(n);
                    out.write(data);
                    out.flush();
                    seen[0] = s.getSession().getProtocol() + (needAuth ? " " + s.getSession().getPeerPrincipal() : "");
                    in.read();
                } catch (IOException e) {
                    seen[0] = "failed";
                }
            });
            t.start();
            try (SSLSocket s = (SSLSocket) client.getSocketFactory().createSocket(InetAddress.getLoopbackAddress(), listen.getLocalPort())) {
                s.setSoTimeout(60_000);
                if (protocol != null) s.setEnabledProtocols(new String[] {protocol});
                run.run(s);
            } catch (SSLException | SocketException e) {
                // The other side can close the connection before it is ready for the last message.
                System.out.println(title + " handshake failed");
            }
            t.join();
            System.out.println(title + " server: " + seen[0]);
        }
    }

    static void echo(SSLSocket s, int n) throws Exception {
        byte[] data = new byte[n];
        new Random(n).nextBytes(data);
        DataOutputStream out = new DataOutputStream(s.getOutputStream());
        out.writeInt(n);
        out.write(data);
        out.flush();
        DataInputStream in = new DataInputStream(s.getInputStream());
        byte[] back = new byte[in.readInt()];
        in.readFully(back);
        SSLSession session = s.getSession();
        System.out.println(Arrays.equals(data, back) + " " + session.getProtocol() + " " + session.isValid() + " " + session.getPeerCertificates().length
                + " " + ((X509Certificate) session.getPeerCertificates()[0]).getSubjectX500Principal() + " " + (session.getCipherSuite().contains("GCM") || session.getCipherSuite().contains("CHACHA")));
    }

    public static void main(String[] args) throws Exception {
        KeyPair caKey = pair("EC", 256), ecKey = pair("EC", 256), rsaKey = pair("RSA", 2048), otherKey = pair("EC", 384);
        X509Certificate ca = certificate(caKey.getPublic(), "ca", "ca", caKey.getPrivate(), true);
        X509Certificate other = certificate(otherKey.getPublic(), "other", "other", otherKey.getPrivate(), true);
        X509Certificate ec = certificate(ecKey.getPublic(), "ec", "ca", caKey.getPrivate(), false);
        X509Certificate rsa = certificate(rsaKey.getPublic(), "rsa", "ca", caKey.getPrivate(), false);
        SSLContext ecServer = context(ecKey, new Certificate[] {ec, ca}, ca), rsaServer = context(rsaKey, new Certificate[] {rsa}, ca);
        SSLContext client = context(null, null, ca), clientWithKey = context(ecKey, new Certificate[] {ec}, ca), stranger = context(null, null, other);

        talk("ec", ecServer, client, null, false, s -> echo(s, 100));
        talk("ec 1.2", ecServer, client, "TLSv1.2", false, s -> echo(s, 200_000));
        talk("rsa", rsaServer, client, "TLSv1.3", false, s -> echo(s, 100_000));
        talk("rsa 1.2", rsaServer, client, "TLSv1.2", false, s -> echo(s, 0));
        talk("client key", ecServer, clientWithKey, "TLSv1.3", true, s -> echo(s, 10));
        talk("client key 1.2", rsaServer, clientWithKey, "TLSv1.2", true, s -> echo(s, 10));
        talk("not trusted", ecServer, stranger, null, false, s -> echo(s, 10));
        talk("no key", ecServer, client, "TLSv1.2", true, s -> echo(s, 10));

        try (SSLServerSocket listen = (SSLServerSocket) rsaServer.getServerSocketFactory().createServerSocket(0, 5, InetAddress.getByName("localhost"))) {
            Thread t = new Thread(() -> {
                for (int i = 0; i < 2; i++) {
                    try (Socket s = listen.accept()) {
                        BufferedReader in = new BufferedReader(new InputStreamReader(s.getInputStream()));
                        String first = in.readLine();
                        while (first != null && !in.readLine().isEmpty()) { }
                        s.getOutputStream().write(("HTTP/1.1 200 OK\r\nContent-Length: " + first.length() + "\r\nConnection: close\r\n\r\n" + first).getBytes());
                    } catch (Exception e) {
                        // The client that trusts another name ends here.
                    }
                }
            });
            t.start();
            HttpsURLConnection c = (HttpsURLConnection) new URL("https://localhost:" + listen.getLocalPort() + "/path").openConnection();
            c.setSSLSocketFactory(client.getSocketFactory());
            System.out.println(c.getResponseCode() + " " + new String(c.getInputStream().readAllBytes()) + " " + c.getServerCertificates().length);
            c = (HttpsURLConnection) new URL("https://localhost:" + listen.getLocalPort() + "/path").openConnection();
            c.setSSLSocketFactory(stranger.getSocketFactory());
            try {
                System.out.println(c.getResponseCode());
            } catch (SSLHandshakeException e) {
                System.out.println("not trusted");
            }
            t.join();
        }
        System.out.println(Arrays.asList(SSLContext.getDefault().getSupportedSSLParameters().getProtocols()).contains("TLSv1.3"));
        alerts(client);
    }

    /** A server that ends the handshake with an alert and leaves the socket open. */
    static void alerts(SSLContext client) throws Exception {
        for (byte[] alert : new byte[][] {{2, 40}, {1, 0}}) {
            try (ServerSocket listen = new ServerSocket(0, 1, InetAddress.getLoopbackAddress());
                    SSLSocket s = (SSLSocket) client.getSocketFactory().createSocket(listen.getInetAddress(), listen.getLocalPort());
                    Socket other = listen.accept()) {
                Thread t = new Thread(() -> {
                    try {
                        other.getInputStream().read(new byte[8192]);
                        other.getOutputStream().write(new byte[] {21, 3, 3, 0, 2, alert[0], alert[1]});
                    } catch (IOException e) {
                        System.out.println(e);
                    }
                });
                t.start();
                s.setSoTimeout(20_000);
                try {
                    s.startHandshake();
                } catch (SocketTimeoutException e) {
                    System.out.println("waited");
                } catch (IOException e) {
                    System.out.println("refused");
                }
                t.join();
            }
        }
    }
}
