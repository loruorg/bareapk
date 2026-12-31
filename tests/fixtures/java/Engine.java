import java.io.*;
import java.math.BigInteger;
import java.nio.ByteBuffer;
import java.security.*;
import java.security.cert.Certificate;
import java.security.cert.X509Certificate;
import java.util.*;
import javax.net.ssl.*;

/** `SSLEngine` driven by hand: protocols for the application, buffers, and the end of a connection. */
public class Engine {
    static void run(SSLEngine a, SSLEngine b, byte[] data, String title) throws Exception {
        int size = a.getSession().getPacketBufferSize(), app = a.getSession().getApplicationBufferSize();
        ByteBuffer ab = ByteBuffer.allocate(size * 4), ba = ByteBuffer.allocateDirect(size * 4), in = ByteBuffer.allocate(data.length + app), out = ByteBuffer.wrap(data), none = ByteBuffer.allocate(app);
        a.beginHandshake(); b.beginHandshake();
        for (int round = 0; round < 5000 && (in.position() < data.length); round++) {
            step(a, out, ab, ba, none); step(b, ByteBuffer.allocate(0), ba, ab, in);
        }
        System.out.println(title + " " + Arrays.equals(Arrays.copyOf(in.array(), in.position()), data) + " " + a.getSession().getProtocol() + " " + a.getApplicationProtocol() + "/" + b.getApplicationProtocol() + " " + a.getSession().getCipherSuite().equals(b.getSession().getCipherSuite()) + " " + a.getSession().getPeerCertificates().length);
        // A server that has only read until now sends its data and nothing in front of it.
        ByteBuffer first = ByteBuffer.allocate(size); int sent = b.wrap(ByteBuffer.wrap(new byte[5]), first).bytesConsumed(); first.flip(); none.clear(); System.out.println(title + " " + sent + " " + a.unwrap(first, none).bytesProduced() + " " + first.remaining());
        a.closeOutbound(); ab.clear(); SSLEngineResult r = a.wrap(ByteBuffer.allocate(0), ab); ab.flip(); System.out.println(title + " " + r.getStatus() + " " + (r.bytesProduced() > 0) + a.isOutboundDone()); r = b.unwrap(ab, none); System.out.println(title + " " + r.getStatus() + " " + b.isInboundDone());
    }

    static void step(SSLEngine e, ByteBuffer src, ByteBuffer net, ByteBuffer from, ByteBuffer to) throws Exception {
        for (Runnable t; (t = e.getDelegatedTask()) != null; ) t.run();
        SSLEngineResult r = e.wrap(src, net);
        if (r.getStatus() == SSLEngineResult.Status.CLOSED) throw new IOException("closed");
        from.flip();
        while (from.hasRemaining()) { r = e.unwrap(from, to); for (Runnable t; (t = e.getDelegatedTask()) != null; ) t.run(); if (r.getStatus() != SSLEngineResult.Status.OK || r.bytesConsumed() == 0) break; }
        from.compact();
    }

    public static void main(String[] args) throws Exception {
        KeyPair k = Tls.pair("EC", 256);
        X509Certificate c = Tls.certificate(k.getPublic(), "engine", "engine", k.getPrivate(), true);
        SSLContext server = Tls.context(k, new Certificate[] {c}, c), client = Tls.context(null, null, c);
        byte[] data = new byte[150_000]; new Random(2).nextBytes(data);
        for (String protocol : new String[] {"TLSv1.3", "TLSv1.2"}) {
            SSLEngine a = client.createSSLEngine("localhost", 443), b = server.createSSLEngine(); a.setUseClientMode(true); b.setUseClientMode(false); a.setEnabledProtocols(new String[] {protocol});
            SSLParameters pa = a.getSSLParameters(), pb = b.getSSLParameters(); pa.setApplicationProtocols(new String[] {"h2", "http/1.1"}); pb.setApplicationProtocols(new String[] {"http/1.1"}); a.setSSLParameters(pa); b.setSSLParameters(pb);
            run(a, b, data, protocol);
        }
        SSLEngine e = client.createSSLEngine(); try { e.beginHandshake(); System.out.println("started"); } catch (IllegalStateException x) { System.out.println("no mode"); }
        e.setUseClientMode(true); ByteBuffer small = ByteBuffer.allocate(5); System.out.println(e.wrap(ByteBuffer.allocate(0), small).getStatus() + " " + e.getUseClientMode() + " " + Arrays.asList(e.getSupportedProtocols()).contains("TLSv1.2")); try { e.unwrap(ByteBuffer.wrap("GET / HTTP/1.1\r\n\r\n".getBytes()), ByteBuffer.allocate(20000)); System.out.println("took it"); } catch (SSLException x) { System.out.println("not TLS"); }
    }
}
