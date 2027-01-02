package com.example.facts;

import android.os.Build;
import android.system.Os;
import android.system.StructUtsname;
import java.time.Instant;
import java.time.LocalDate;
import java.time.ZoneOffset;
import java.time.temporal.ChronoUnit;
import java.util.Locale;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** Who made the phone, which one it is, and the system on it. */
final class Phone {
    /** What `http.agent` and a browser say: the version of Android, the model and the number of the build. */
    static final Pattern AGENT = Pattern.compile("Android ([^;]+); (?:[a-z]{2}-[a-z]{2}; )?(.*?)(?: Build/([^;)]+))?[;)]");

    /** The way of an answer that all phones share. */
    static final String REAL = "phones of all makers";
    private static final Map<String, String> OF_EACH_PHONE = Map.of("net.bt.name", "Android", "ro.secure", "1", "ro.debuggable", "0");

    private Phone() {}

    /** A part of the name of the product, as the first process of a phone finds it in the files. */
    private static String ofProduct(String part) {
        for (String[] partition : Ways.PARTITIONS) {
            String found = Ways.inFile(partition[1], "ro.product." + partition[0] + "." + part);
            if (found != null) {
                return found;
            }
        }
        return null;
    }

    private static void product(Table table, String fact, String java, String part) {
        table.ask(fact, "Build", () -> java);
        Ways.property(table, fact, "ro.product." + part);
        table.ask(fact, "build.prop of the partitions", () -> ofProduct(part));
    }

    /** What a text with a browser's form says. `agent` gives it. */
    static void agent(Table table, String way, Table.Ask agent) {
        String[] facts = {"build.release", "identity.model", "build.id"};
        for (int i = 0; i < facts.length; i++) {
            int group = i + 1;
            table.ask(facts[i], way, () -> {
                Matcher found = AGENT.matcher(agent.now().toString());
                return found.find() ? found.group(group) : null;
            });
        }
    }

    static void ask(Table table) {
        product(table, "identity.brand", Build.BRAND, "brand");
        product(table, "identity.manufacturer", Build.MANUFACTURER, "manufacturer");
        product(table, "identity.model", Build.MODEL, "model");
        product(table, "identity.device", Build.DEVICE, "device");
        product(table, "identity.product", Build.PRODUCT, "name");
        both(table, "identity.board", Build.BOARD, "ro.product.board");
        both(table, "identity.hardware", Build.HARDWARE, "ro.hardware");
        Ways.property(table, "identity.hardware", "ro.boot.hardware");
        Ways.property(table, "identity.platform", "ro.board.platform");
        both(table, "identity.soc_manufacturer", Build.SOC_MANUFACTURER, "ro.soc.manufacturer");
        both(table, "identity.soc_model", Build.SOC_MODEL, "ro.soc.model");
        both(table, "identity.bootloader", Build.BOOTLOADER, "ro.bootloader");
        table.ask("identity.radio", "Build.getRadioVersion", Build::getRadioVersion);
        Ways.property(table, "identity.radio", "gsm.version.baseband");
        table.ask("identity.serial", "Build.SERIAL", () -> Build.SERIAL);
        table.ask("identity.serial", "Build.getSerial", Build::getSerial);
        table.ask("identity.serial", "ro.serialno", () -> Ways.getprop("ro.serialno"));
        table.ask("identity.serial", "ro.boot.serialno", () -> Machine.property("ro.boot.serialno"));
        for (String[] partition : Ways.PARTITIONS) {
            for (String part : new String[] {"brand", "manufacturer", "model", "device", "name"}) {
                Ways.property(table, "partition." + partition[0] + "." + part, "ro.product." + partition[0] + "." + part);
            }
            Ways.property(table, "partition." + partition[0] + ".fingerprint", "ro." + partition[0] + ".build.fingerprint");
        }
        for (Build.Partition partition : Build.getFingerprintedPartitions()) {
            if (!partition.getName().equals("bootimage")) {
                table.ask("partition." + partition.getName() + ".fingerprint", "Build.getFingerprintedPartitions",
                        partition::getFingerprint);
            }
        }
        system(table);
        kernel(table);
        process(table);
        for (String name : OF_EACH_PHONE.keySet()) {
            Ways.property(table, "property." + name, name);
            table.ask("property." + name, REAL, () -> OF_EACH_PHONE.get(name));
        }
    }

    /** How the process of an app calls itself. */
    private static void process(Table table) {
        String name = "process.name";
        table.ask(name, "/proc/self/cmdline", () -> {
            String all = Ways.file("/proc/self/cmdline").split("\0")[0];
            // The kernel keeps 15 letters, and Android gives it the last ones.
            return all.substring(Math.max(0, all.length() - 15));
        });
        table.ask(name, "/proc/self/comm", () -> Ways.value("/proc/self/comm"));
        table.ask(name, "/proc/self/status", () -> Ways.file("/proc/self/status").split("\n")[0].split(":")[1].trim());
        String context = "process.context";
        table.ask(context, "/proc/self/attr/current", () -> Ways.value("/proc/self/attr/current").split(":")[2]);
        table.ask(context, "id", () -> {
            String[] parts = Ways.run("id").split("context=");
            return parts.length < 2 ? null : parts[1].trim().split(":")[2];
        });
    }

    private static void both(Table table, String fact, String java, String property) {
        table.ask(fact, "Build", () -> java);
        Ways.property(table, fact, property);
    }

    private static void system(Table table) {
        both(table, "build.id", Build.ID, "ro.build.id");
        both(table, "build.display", Build.DISPLAY, "ro.build.display.id");
        both(table, "build.incremental", Build.VERSION.INCREMENTAL, "ro.build.version.incremental");
        both(table, "build.security_patch", Build.VERSION.SECURITY_PATCH, "ro.build.version.security_patch");
        both(table, "build.type", Build.TYPE, "ro.build.type");
        both(table, "build.tags", Build.TAGS, "ro.build.tags");
        both(table, "build.user", Build.USER, "ro.build.user");
        both(table, "build.host", Build.HOST, "ro.build.host");
        both(table, "build.base_os", Build.VERSION.BASE_OS.isEmpty() ? null : Build.VERSION.BASE_OS, "ro.build.version.base_os");
        both(table, "build.release", Build.VERSION.RELEASE, "ro.build.version.release");
        both(table, "build.sdk", String.valueOf(Build.VERSION.SDK_INT), "ro.build.version.sdk");
        both(table, "build.codename", Build.VERSION.CODENAME, "ro.build.version.codename");
        both(table, "build.fingerprint", Build.FINGERPRINT, "ro.build.fingerprint");
        table.ask("build.fingerprint", "made from the other fields", () -> String.format(Locale.ROOT, "%s/%s/%s:%s/%s/%s:%s/%s",
                Build.BRAND, Build.PRODUCT, Build.DEVICE, Build.VERSION.RELEASE, Build.ID, Build.VERSION.INCREMENTAL,
                Build.TYPE, Build.TAGS));
        table.ask("build.time", "Build.TIME", () -> Build.TIME / 1000);
        Ways.property(table, "build.time", "ro.build.date.utc");
        // A maker builds a system some weeks around the day of its security patch.
        table.ask("build.time_fits_its_patch", "Build", () -> Math.abs(ChronoUnit.DAYS.between(
                LocalDate.parse(Build.VERSION.SECURITY_PATCH), Instant.ofEpochMilli(Build.TIME).atZone(ZoneOffset.UTC).toLocalDate())) <= 60);
        table.ask("build.time_fits_its_patch", REAL, () -> true);
        Ways.property(table, "build.first_api_level", "ro.product.first_api_level");
        Ways.property(table, "build.vendor_security_patch", "ro.vendor.build.security_patch");
        agent(table, "http.agent", () -> System.getProperty("http.agent"));
    }

    private static void kernel(Table table) {
        StructUtsname own = Os.uname();
        String version = "/proc/version";
        table.ask("build.kernel_release", "Os.uname", () -> own.release);
        table.ask("build.kernel_release", "os.version", () -> System.getProperty("os.version"));
        table.ask("build.kernel_release", "uname of C", () -> Machine.uname(2));
        table.ask("build.kernel_release", "uname -r", () -> Ways.run("uname", "-r").trim());
        table.ask("build.kernel_release", version, () -> Ways.value(version).split(" ")[2]);
        table.ask("build.kernel_release", "/proc/sys/kernel/osrelease", () -> Ways.value("/proc/sys/kernel/osrelease"));
        table.ask("build.kernel_version", "Os.uname", () -> own.version);
        table.ask("build.kernel_version", "uname of C", () -> Machine.uname(3));
        table.ask("build.kernel_version", "uname -v", () -> Ways.run("uname", "-v").trim());
        table.ask("build.kernel_version", version, () -> {
            String all = Ways.value(version);
            int at = all.lastIndexOf('#');
            return at < 0 ? null : all.substring(at);
        });
        table.ask("build.kernel_version", "/proc/sys/kernel/version", () -> Ways.value("/proc/sys/kernel/version"));
        table.ask("processor.machine", "Os.uname", () -> own.machine);
        table.ask("processor.machine", "os.arch", () -> System.getProperty("os.arch"));
        table.ask("processor.machine", "uname of C", () -> Machine.uname(4));
        table.ask("processor.machine", "uname -m", () -> Ways.run("uname", "-m").trim());
    }
}
