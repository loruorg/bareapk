import java.io.*;
import java.net.*;
import java.nio.*;
import java.nio.channels.*;
import java.nio.charset.StandardCharsets;
import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.AtomicInteger;

/** TCP and UDP over loopback: streams, channels, selectors, and an HTTP client. */
public class Sockets {
    /** By its name, because Android gives {@code ::1} as the loopback address, and that has another name. */
    static final InetAddress HERE = here();

    static InetAddress here() {
        try {
            return InetAddress.getByName("localhost");
        } catch (UnknownHostException e) {
            throw new AssertionError(e);
        }
    }


    static void streams() throws Exception {
        try (ServerSocket server = new ServerSocket(0, 5, HERE)) {
            Thread echo = new Thread(() -> {
                for (int i = 0; i < 2; i++) {
                    try (Socket s = server.accept()) {
                        InputStream in = s.getInputStream();
                        OutputStream out = s.getOutputStream();
                        byte[] buffer = new byte[5000];
                        int n;
                        while ((n = in.read(buffer)) >= 0) {
                            for (int k = 0; k < n; k++) buffer[k] ^= 0x20;
                            out.write(buffer, 0, n);
                        }
                    } catch (IOException e) {
                        System.out.println("server " + e);
                    }
                }
            });
            echo.start();
            try (Socket s = new Socket(HERE, server.getLocalPort())) {
                s.setTcpNoDelay(true);
                s.setKeepAlive(true);
                s.setSoLinger(true, 3);
                System.out.println(s.isConnected() + " " + s.getTcpNoDelay() + s.getKeepAlive() + s.getSoLinger() + " "
                        + s.getInetAddress().isLoopbackAddress() + (s.getPort() == server.getLocalPort()) + (s.getLocalPort() > 0));
                s.getOutputStream().write("Hello".getBytes());
                byte[] b = new byte[5];
                new DataInputStream(s.getInputStream()).readFully(b);
                System.out.println(new String(b));
                s.setSoTimeout(30);
                try {
                    s.getInputStream().read();
                } catch (SocketTimeoutException e) {
                    System.out.println("timeout " + s.getSoTimeout());
                }
                s.shutdownOutput();
                s.setSoTimeout(0);
                System.out.println(s.getInputStream().read() + " " + s.isOutputShutdown());
            }
            byte[] big = new byte[1_000_000];
            new Random(1).nextBytes(big);
            try (Socket s = new Socket()) {
                s.connect(new InetSocketAddress(HERE, server.getLocalPort()), 1000);
                Thread writer = new Thread(() -> {
                    try {
                        s.getOutputStream().write(big);
                        s.shutdownOutput();
                    } catch (IOException e) {
                        System.out.println("writer " + e);
                    }
                });
                writer.start();
                byte[] back = s.getInputStream().readAllBytes();
                for (int i = 0; i < back.length; i++) back[i] ^= 0x20;
                System.out.println(back.length + " " + Arrays.equals(big, back));
                writer.join();
            }
            echo.join();
            server.setSoTimeout(20);
            try {
                server.accept();
            } catch (SocketTimeoutException e) {
                System.out.println("no client");
            }
        }
        ServerSocket gone = new ServerSocket(0, 1, HERE);
        int port = gone.getLocalPort();
        gone.close();
        try {
            new Socket(HERE, port);
        } catch (ConnectException e) {
            System.out.println("refused");
        }
        try {
            gone.accept();
        } catch (SocketException e) {
            System.out.println("closed " + gone.isClosed());
        }
        ServerSocket waits = new ServerSocket(0, 1, HERE);
        Thread closer = new Thread(() -> {
            try {
                Thread.sleep(30);
                waits.close();
            } catch (Exception e) {
                System.out.println(e);
            }
        });
        closer.start();
        try {
            waits.accept();
        } catch (SocketException e) {
            System.out.println("closed while it waited");
        }
        closer.join();
        lost();
    }

    /** A stream that waits for data ends with these texts when its socket is closed here, or cut off by the other side. */
    static void lost() throws Exception {
        try (ServerSocket server = new ServerSocket(0, 1, HERE)) {
            Socket client = new Socket(HERE, server.getLocalPort());
            Socket other = server.accept();
            Thread closer = new Thread(() -> {
                try {
                    Thread.sleep(30);
                    client.close();
                } catch (Exception e) {
                    System.out.println(e);
                }
            });
            closer.start();
            try {
                client.getInputStream().read();
            } catch (SocketException e) {
                System.out.println(e.getMessage());
            }
            closer.join();
            other.close();
            Socket second = new Socket(HERE, server.getLocalPort());
            Socket rude = server.accept();
            rude.setSoLinger(true, 0);
            rude.close();
            try {
                second.getInputStream().read();
            } catch (SocketException e) {
                System.out.println(e.getMessage());
            }
            second.close();
        }
    }

    static void selector() throws Exception {
        try (Selector selector = Selector.open(); ServerSocketChannel server = ServerSocketChannel.open()) {
            server.bind(new InetSocketAddress(HERE, 0));
            server.configureBlocking(false);
            server.register(selector, SelectionKey.OP_ACCEPT);
            int port = ((InetSocketAddress) server.getLocalAddress()).getPort();
            ExecutorService pool = Executors.newFixedThreadPool(4);
            List<Future<Integer>> clients = new ArrayList<>();
            for (int c = 0; c < 8; c++) {
                int id = c;
                clients.add(pool.submit(() -> {
                    try (SocketChannel ch = SocketChannel.open(new InetSocketAddress(HERE, port))) {
                        int sum = 0;
                        for (int i = 0; i < 20; i++) {
                            ByteBuffer b = ByteBuffer.allocate(8).putInt(id).putInt(i);
                            b.flip();
                            while (b.hasRemaining()) ch.write(b);
                            ByteBuffer r = ByteBuffer.allocateDirect(4);
                            while (r.hasRemaining()) if (ch.read(r) < 0) throw new EOFException();
                            sum += r.flip().getInt();
                        }
                        return sum;
                    }
                }));
            }
            int closed = 0, accepted = 0;
            while (closed < 8) {
                selector.select();
                for (Iterator<SelectionKey> it = selector.selectedKeys().iterator(); it.hasNext(); ) {
                    SelectionKey k = it.next();
                    it.remove();
                    if (k.isAcceptable()) {
                        SocketChannel ch = server.accept();
                        ch.configureBlocking(false);
                        ch.register(selector, SelectionKey.OP_READ, ByteBuffer.allocate(8));
                        accepted++;
                    } else if (k.isReadable()) {
                        SocketChannel ch = (SocketChannel) k.channel();
                        ByteBuffer b = (ByteBuffer) k.attachment();
                        if (ch.read(b) < 0) {
                            ch.close();
                            closed++;
                        } else if (!b.hasRemaining()) {
                            b.flip();
                            int answer = b.getInt() * 1000 + b.getInt();
                            b.clear();
                            ch.write(ByteBuffer.allocate(4).putInt(0, answer));
                        }
                    }
                }
            }
            int total = 0;
            for (Future<Integer> f : clients) total += f.get();
            pool.shutdown();
            System.out.println(accepted + " " + total + " " + selector.selectNow());
            long start = System.nanoTime();
            System.out.println(selector.select(30) + " " + (System.nanoTime() - start > 20_000_000L));
            new Thread(selector::wakeup).start();
            System.out.println(selector.select());
        }
        Pipe pipe = Pipe.open();
        pipe.sink().write(ByteBuffer.wrap("pipe".getBytes()));
        pipe.sink().close();
        ByteBuffer b = ByteBuffer.allocate(10);
        while (pipe.source().read(b) >= 0) { }
        System.out.println(new String(b.array(), 0, b.position()));
    }

    static void datagrams() throws Exception {
        try (DatagramSocket a = new DatagramSocket(0, HERE); DatagramSocket b = new DatagramSocket(0, HERE)) {
            byte[] text = "datagram".getBytes();
            a.send(new DatagramPacket(text, text.length, HERE, b.getLocalPort()));
            a.send(new DatagramPacket(new byte[0], 0, HERE, b.getLocalPort()));
            DatagramPacket p = new DatagramPacket(new byte[4], 4);
            b.receive(p);
            System.out.println(new String(p.getData(), 0, p.getLength()) + " " + (p.getPort() == a.getLocalPort()));
            p.setLength(4);
            b.receive(p);
            System.out.println(p.getLength());
            b.setSoTimeout(20);
            try {
                b.receive(p);
            } catch (SocketTimeoutException e) {
                System.out.println("nothing");
            }
        }
        try (DatagramChannel a = DatagramChannel.open().bind(new InetSocketAddress(HERE, 0)); DatagramChannel b = DatagramChannel.open()) {
            b.connect(a.getLocalAddress());
            System.out.println(b.write(ByteBuffer.wrap("channel".getBytes())));
            ByteBuffer in = ByteBuffer.allocate(20);
            SocketAddress from = a.receive(in);
            System.out.println(from.equals(b.getLocalAddress()) + " " + in.position());
            a.configureBlocking(false);
            System.out.println(a.receive(in));
        }
    }

    static void asynchronous() throws Exception {
        try (AsynchronousServerSocketChannel server = AsynchronousServerSocketChannel.open().bind(new InetSocketAddress(HERE, 0));
                AsynchronousSocketChannel client = AsynchronousSocketChannel.open()) {
            Future<AsynchronousSocketChannel> accepted = server.accept();
            client.connect(server.getLocalAddress()).get(5, TimeUnit.SECONDS);
            try (AsynchronousSocketChannel other = accepted.get(5, TimeUnit.SECONDS)) {
                ByteBuffer in = ByteBuffer.allocate(10);
                CompletableFuture<Integer> read = new CompletableFuture<>();
                other.read(in, null, new CompletionHandler<Integer, Void>() {
                    public void completed(Integer n, Void a) { read.complete(n); }
                    public void failed(Throwable t, Void a) { read.completeExceptionally(t); }
                });
                client.write(ByteBuffer.wrap("async".getBytes())).get();
                System.out.println(read.get(60, TimeUnit.SECONDS) + " " + new String(in.array(), 0, in.position()));
            }
        }
    }

    /**
     * Answers `count` requests, each with its method, path and body. A client can open a second connection while the first one
     * stays open, so each has its thread.
     */
    static Thread http(ServerSocket server, int count) {
        AtomicInteger left = new AtomicInteger(count);
        Thread t = new Thread(() -> {
            try {
                while (true) {
                    Socket s = server.accept();
                    Thread one = new Thread(() -> answer(server, s, left));
                    one.setDaemon(true);
                    one.start();
                }
            } catch (IOException e) {
                if (left.get() > 0) System.out.println("http " + e);
            }
        });
        t.start();
        return t;
    }

    static void answer(ServerSocket server, Socket s, AtomicInteger left) {
        try (s) {
            BufferedInputStream in = new BufferedInputStream(s.getInputStream());
            for (String first; (first = request(in)) != null; ) {
                int length = 0;
                for (String h; !(h = line(in)).isEmpty(); ) {
                    if (h.toLowerCase(Locale.ROOT).startsWith("content-length:")) length = Integer.parseInt(h.substring(15).trim());
                }
                byte[] body = in.readNBytes(length);
                String path = first.split(" ")[1];
                String text = first + "|" + new String(body, StandardCharsets.UTF_8);
                String head = path.equals("/moved") ? "HTTP/1.1 302 Found\r\nLocation: /new\r\n" : path.equals("/none") ? "HTTP/1.1 404 Not Found\r\n" : "HTTP/1.1 200 OK\r\nX-A: 1\r\nX-A: 2\r\n";
                OutputStream out = s.getOutputStream();
                if (path.equals("/chunks")) {
                    out.write((head + "Transfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n5\r\ndefgh\r\n0\r\n\r\n").getBytes());
                } else {
                    byte[] data = text.getBytes(StandardCharsets.UTF_8);
                    out.write((head + "Content-Length: " + data.length + "\r\n\r\n").getBytes());
                    out.write(data);
                }
                if (left.decrementAndGet() == 0) server.close();
            }
        } catch (IOException e) {
            if (left.get() > 0) System.out.println("http " + e);
        }
    }

    /** The first line of the next request. A client without use for the rest of an answer closes the connection at once. */
    static String request(InputStream in) throws IOException {
        try {
            return line(in);
        } catch (SocketException closed) {
            return null;
        }
    }

    static String line(InputStream in) throws IOException {
        StringBuilder s = new StringBuilder();
        for (int c; (c = in.read()) != '\n'; ) {
            if (c < 0) return null;
            if (c != '\r') s.append((char) c);
        }
        return s.toString();
    }

    static void client() throws Exception {
        try (ServerSocket server = new ServerSocket(0, 5, HERE)) {
            Thread t = http(server, 6);
            String base = "http://localhost:" + server.getLocalPort();
            HttpURLConnection c = (HttpURLConnection) new URL(base + "/one?q=1").openConnection();
            System.out.println(c.getResponseCode() + " " + c.getResponseMessage() + " " + c.getHeaderFields().get("X-A").size() + " " + new String(c.getInputStream().readAllBytes()));
            c = (HttpURLConnection) new URL(base + "/post").openConnection();
            c.setRequestMethod("POST");
            c.setDoOutput(true);
            c.getOutputStream().write("body \u20ac".getBytes(StandardCharsets.UTF_8));
            System.out.println(c.getContentLength() + " " + new String(c.getInputStream().readAllBytes(), StandardCharsets.UTF_8));
            c = (HttpURLConnection) new URL(base + "/moved").openConnection();
            System.out.println(c.getResponseCode() + " " + new String(c.getInputStream().readAllBytes()) + " " + c.getURL().getPath());
            c = (HttpURLConnection) new URL(base + "/none").openConnection();
            System.out.println(c.getResponseCode() + " " + new String(c.getErrorStream().readAllBytes()));
            System.out.println(new String(new URL(base + "/chunks").openStream().readAllBytes()));
            t.join();
        }
    }

    static void addresses() throws Exception {
        System.out.println(InetAddress.getByName("127.0.0.1") + " " + InetAddress.getByName("::1").isLoopbackAddress() + " " + InetAddress.getByAddress("x", new byte[] {1, 2, 3, 4}));
        System.out.println(InetAddress.getByName("localhost").isLoopbackAddress() + " " + new InetSocketAddress("10.0.0.1", 80) + " " + InetSocketAddress.createUnresolved("no.example", 5).isUnresolved());
        try {
            InetAddress.getByName("no such name");
        } catch (UnknownHostException e) {
            System.out.println("unknown");
        }
        NetworkInterface lo = NetworkInterface.getByInetAddress(InetAddress.getByName("127.0.0.1"));
        System.out.println(lo.isLoopback() + " " + lo.isUp() + " " + Collections.list(NetworkInterface.getNetworkInterfaces()).contains(lo));
        System.out.println(new URI("http://user@host:81/a/../b?x=y#f").normalize() + " " + URLEncoder.encode("a b&\u00e4", "UTF-8") + " " + URLDecoder.decode("a+b%26", "UTF-8"));
    }

    public static void main(String[] args) throws Exception {
        streams();
        selector();
        datagrams();
        asynchronous();
        client();
        addresses();
    }
}
