package com.bareapk;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.concurrent.TimeUnit;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

/** The tests use the built-in test app. Build it with {@code cargo build -p bareapk --all-features}. */
class BareApkTest {
    @TempDir
    Path folder;

    private Runtime runtime;
    private App app;

    @BeforeEach
    void start() throws Exception {
        String suffix = System.getProperty("os.name").startsWith("Windows") ? ".exe" : "";
        Path target = Path.of(Optional.ofNullable(System.getenv("CARGO_TARGET_DIR")).orElse("../../target"), "debug").toAbsolutePath();
        Path apk = Files.createFile(folder.resolve("test.apk"));
        runtime = new Runtime(new Runtime.Options()
                .program(target.resolve("bareapk" + suffix))
                .data(folder)
                .image(folder)
                .argument("--session-program")
                .argument(target.resolve("bareapk-test-session" + suffix).toString()));
        app = runtime.start(new StartOptions(apk).width(720).height(1280));
    }

    @AfterEach
    void stop() {
        runtime.close();
    }

    @Test
    void inputAndViews() {
        app.tap("id=count");
        app.tapAt(100, 400);
        assertEquals("Taps: 2", app.waitFor("class=Button").text());
        app.typeText("guava \"é\"", new Actions.TypeTextOptions().selector("id=field"));
        assertEquals("guava \"é\"", app.find("id=field").get(0).text());
        app.swipe(new Point(10, 10), new Point(10, 200), new Actions.SwipeOptions().durationMs(20));
    }

    @Test
    void theRest() {
        assertEquals((byte) 0x89, app.screenshot()[0]);
        // The last byte of the width in the header of the file.
        assertEquals(64, app.icon(new Actions.IconOptions().size(64))[19]);
        assertEquals(32, app.icon(new Actions.IconOptions().size(64).shortcut("new"))[19]);
        assertEquals("com.bareapk.test", app.info().packageName());
        app.setClipboard("copied");
        assertEquals("copied", app.getClipboard());
        assertEquals("echo\n", app.shell("echo").output());
    }

    @Test
    void eventsAndErrors() throws Exception {
        BareApkException error = assertThrows(BareApkException.class, () -> app.waitFor("text=Nothing", new Actions.WaitForOptions().timeoutMs(50)));
        assertEquals("timeout", error.kind());
        assertEquals("started", app.nextEvent(1, TimeUnit.SECONDS).orElseThrow().kind());
        app.close();
        app.close();
        assertThrows(BareApkException.class, () -> app.info());
    }

    @Test
    void json() {
        Map<String, Object> value = Map.of("a", List.of(1L, 2.5, true, "x\n\"\\é"));
        assertEquals(value, Json.parse(Json.write(value)));
        assertThrows(IllegalArgumentException.class, () -> Json.parse("{\"a\":"));
    }
}
