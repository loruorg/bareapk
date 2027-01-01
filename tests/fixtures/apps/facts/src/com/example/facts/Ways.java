package com.example.facts;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Map;

/** The ways to ask that several facts use. */
final class Ways {
    /** The partitions with a `build.prop`, in the order in which the first process of a phone takes the name of the product. */
    static final String[][] PARTITIONS = {
        {"product", "/product/etc/build.prop"},
        {"odm", "/odm/etc/build.prop"},
        {"vendor", "/vendor/build.prop"},
        {"system_ext", "/system_ext/etc/build.prop"},
        {"system", "/system/build.prop"},
    };

    private static final Map<String, String> PROPERTIES = new HashMap<>();
    private static final Map<String, Map<String, String>> FILES = new HashMap<>();

    private Ways() {}

    /** The next answers are new ones. */
    static synchronized void forget() {
        PROPERTIES.clear();
        FILES.clear();
    }

    static String read(InputStream from) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] part = new byte[8192];
        for (int n; (n = from.read(part)) > 0;) {
            out.write(part, 0, n);
        }
        return new String(out.toByteArray(), StandardCharsets.UTF_8);
    }

    static String file(String path) throws IOException {
        try (InputStream in = new FileInputStream(path)) {
            return read(in);
        }
    }

    /** A file with one value. */
    static String value(String path) throws IOException {
        return file(path).trim();
    }

    static String run(String... command) throws IOException {
        Process process = new ProcessBuilder(command).redirectErrorStream(true).start();
        process.getOutputStream().close();
        return read(process.getInputStream());
    }

    /** A property as the program `getprop` prints it. All are read at once. Null when there is none. */
    static synchronized String getprop(String name) throws IOException {
        if (PROPERTIES.isEmpty()) {
            for (String line : run("getprop").split("\n(?=\\[)")) {
                int at = line.indexOf("]: [");
                int end = line.lastIndexOf(']');
                if (at > 0 && end > at + 3) {
                    PROPERTIES.put(line.substring(1, at), line.substring(at + 4, end));
                }
            }
        }
        return PROPERTIES.get(name);
    }

    /** `SystemProperties`, which many apps reach by reflection. */
    static String reflected(String name) throws Exception {
        Object value = Class.forName("android.os.SystemProperties").getMethod("get", String.class).invoke(null, name);
        return value == null || value.toString().isEmpty() ? null : value.toString();
    }

    private static synchronized Map<String, String> properties(String path) {
        return FILES.computeIfAbsent(path, p -> {
            Map<String, String> out = new HashMap<>();
            try {
                for (String line : file(p).split("\n")) {
                    int at = line.indexOf('=');
                    if (at > 0 && !line.startsWith("#")) {
                        out.put(line.substring(0, at).trim(), line.substring(at + 1).trim());
                    }
                }
            } catch (IOException e) {
                out.put("", e.toString());
            }
            return out;
        });
    }

    /** A property in the `build.prop` of a partition. */
    static String inFile(String path, String name) {
        return properties(path).get(name);
    }

    /** A property in the first partition that has it. */
    static String inFiles(String name) {
        for (String[] partition : PARTITIONS) {
            String found = inFile(partition[1], name);
            if (found != null) {
                return found;
            }
        }
        return null;
    }

    /** Asks for a property in each way. `null` and an empty text say that the phone has none. */
    static void property(Table table, String fact, String name) {
        table.ask(fact, "getprop " + name, () -> getprop(name));
        table.ask(fact, "SystemProperties " + name, () -> reflected(name));
        table.ask(fact, "__system_property_get " + name, () -> {
            String value = Machine.property(name);
            // The C library says this in place of a value with more than 91 letters.
            return value != null && value.startsWith("Must use __system_property_read_callback()") ? "! too long" : value;
        });
        table.ask(fact, "__system_property_read_callback " + name, () -> Machine.longProperty(name));
        table.ask(fact, "build.prop " + name, () -> inFiles(name));
    }

    /** A property of the telephone. It has one value for each slot, and the first one is that of the card in use. */
    static void ofFirstSlot(Table table, String fact, String name) {
        table.ask(fact, "getprop " + name, () -> first(getprop(name)));
        table.ask(fact, "__system_property_get " + name, () -> first(Machine.property(name)));
    }

    private static String first(String all) {
        String value = all == null ? "" : all.split(",", -1)[0];
        return value.isEmpty() ? null : value;
    }

    static boolean exists(String path) {
        return new File(path).exists();
    }
}
