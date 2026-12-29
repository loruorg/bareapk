package com.bareapk;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionException;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.LinkedBlockingQueue;

/** Starts apps. Closing it stops all of them. */
public final class Runtime implements AutoCloseable {
    /** How to run the {@code bareapk} program. */
    public static final class Options {
        private String program = "bareapk";
        private final List<String> arguments = new ArrayList<>();

        /** The program, when it is not on the {@code PATH}. */
        public Options program(Path program) {
            this.program = program.toString();
            return this;
        }

        /** Folder for profiles and platform files, in place of the one of the user. */
        public Options data(Path folder) {
            return argument("--data").argument(folder.toString());
        }

        /** Platform folder, in place of an installed one. */
        public Options image(Path folder) {
            return argument("--image").argument(folder.toString());
        }

        /** One more argument for the program. */
        public Options argument(String argument) {
            arguments.add(argument);
            return this;
        }
    }

    private final Process process;
    private final OutputStream input;
    private final Map<Long, CompletableFuture<Object>> waiting = new HashMap<>();
    private final Map<String, BlockingQueue<Optional<Event>>> events = new ConcurrentHashMap<>();
    private final Thread reader;
    private long last;
    private boolean closed;

    /** Uses the program on the {@code PATH}. */
    public Runtime() {
        this(new Options());
    }

    /** Starts the program. */
    public Runtime(Options options) {
        List<String> command = new ArrayList<>(List.of(options.program));
        command.addAll(options.arguments);
        command.add("driver");
        try {
            process = new ProcessBuilder(command).redirectError(ProcessBuilder.Redirect.INHERIT).start();
        } catch (IOException error) {
            throw new BareApkException("not_found", "cannot start bareapk: " + error.getMessage() + ". See https://bareapk.com/docs");
        }
        input = process.getOutputStream();
        reader = new Thread(this::read, "bareapk");
        reader.setDaemon(true);
        reader.start();
    }

    /** Starts an app and returns when it answers. */
    public App start(StartOptions options) {
        return new App(this, Json.text(ask("start", options.values), "id"));
    }

    /** Starts an app with the usual options. */
    public App start(Path apk) {
        return start(new StartOptions(apk));
    }

    BlockingQueue<Optional<Event>> events(String app) {
        return events.computeIfAbsent(app, name -> new LinkedBlockingQueue<>());
    }

    Object ask(String method, Map<String, Object> parameters) {
        CompletableFuture<Object> answer = new CompletableFuture<>();
        synchronized (this) {
            if (closed) throw ended();
            long id = ++last;
            waiting.put(id, answer);
            Map<String, Object> message = Map.of("id", id, "method", method, "params", parameters);
            try {
                input.write((Json.write(message) + "\n").getBytes(StandardCharsets.UTF_8));
                input.flush();
            } catch (IOException error) {
                throw ended();
            }
        }
        try {
            return answer.join();
        } catch (CompletionException error) {
            // The exception of the reader thread has its stack, not that of the caller.
            BareApkException cause = (BareApkException) error.getCause();
            throw new BareApkException(cause.kind(), cause.getMessage());
        }
    }

    private static BareApkException ended() {
        return new BareApkException("ended", "the bareapk program has ended");
    }

    private void read() {
        try (BufferedReader output = new BufferedReader(new InputStreamReader(process.getInputStream(), StandardCharsets.UTF_8))) {
            for (String line = output.readLine(); line != null; line = output.readLine()) receive(Json.parse(line));
        } catch (IOException error) {
            // The program is gone, which the end of the input says too.
        }
        List<CompletableFuture<Object>> open;
        synchronized (this) {
            closed = true;
            open = List.copyOf(waiting.values());
            waiting.clear();
        }
        open.forEach(answer -> answer.completeExceptionally(ended()));
        events.values().forEach(queue -> queue.add(Optional.empty()));
    }

    private void receive(Object message) {
        Object event = Json.field(message, "event");
        if (event != null) {
            events(Json.text(message, "app")).add(Optional.of(Event.read(event)));
            return;
        }
        CompletableFuture<Object> answer;
        synchronized (this) {
            answer = waiting.remove(Json.number(message, "id"));
        }
        if (answer == null) return;
        Object error = Json.field(message, "error");
        if (error == null) answer.complete(Json.field(message, "result"));
        else answer.completeExceptionally(new BareApkException(Json.text(error, "kind"), Json.text(error, "message")));
    }

    /** Stops all apps and the program. */
    @Override
    public void close() {
        try {
            input.close();
            reader.join();
            process.waitFor();
        } catch (IOException error) {
            process.destroy();
        } catch (InterruptedException error) {
            process.destroy();
            Thread.currentThread().interrupt();
        }
    }

    List<Object> running() {
        return ask("list", Collections.emptyMap()) instanceof List<?> list ? List.copyOf(list) : List.of();
    }
}
