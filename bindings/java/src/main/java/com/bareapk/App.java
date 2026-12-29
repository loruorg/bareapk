package com.bareapk;

import java.util.Map;
import java.util.Optional;
import java.util.concurrent.TimeUnit;

/** A running app. Closing it stops it. */
public final class App extends Actions implements AutoCloseable {
    private final Runtime runtime;
    private final String id;

    App(Runtime runtime, String id) {
        this.runtime = runtime;
        this.id = id;
    }

    /** Number of the app. */
    public String id() {
        return id;
    }

    @Override
    Object act(String action, Map<String, Object> arguments) {
        return Json.picture(runtime.ask("act", Map.of("app", id, "action", action, "arguments", arguments)));
    }

    /** Waits for the next event since the start. It is empty when none comes in this time or the app has ended. */
    public Optional<Event> nextEvent(long time, TimeUnit unit) throws InterruptedException {
        Optional<Event> event = runtime.events(id).poll(time, unit);
        return event == null ? Optional.empty() : event;
    }

    /** Lets the app save its state and ends it. */
    public void stop() {
        runtime.ask("stop", Map.of("app", id));
    }

    @Override
    public void close() {
        if (runtime.running().stream().anyMatch(app -> id.equals(Json.text(app, "id")))) stop();
    }
}
