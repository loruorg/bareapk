package com.example.facts;

import android.app.ActivityManager;
import android.app.usage.StorageStatsManager;
import android.content.Context;
import android.os.Build;
import android.os.StatFs;
import android.os.storage.StorageManager;
import android.system.Os;
import android.system.OsConstants;
import java.io.File;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/** The processor, the memory and the storage. */
final class Hardware {
    private static final String CORES = "/sys/devices/system/cpu/";
    /** `sysconf` of Bionic. */
    private static final int PAGE_SIZE = 0x27;
    private static final int CONFIGURED = 0x60;
    private static final int ONLINE = 0x61;
    private static final int PAGES = 0x62;

    private Hardware() {}

    /** The first number when the second one is as good as the same, else the second one. For values that change all the time. */
    static String near(double first, double second, double part) {
        boolean isSame = Math.abs(first - second) <= Math.abs(first) * part;
        return String.format(Locale.ROOT, "%.0f", isSame ? first : second);
    }

    /** How many numbers a list such as `0-3,5` has. */
    private static int count(String list) {
        int out = 0;
        for (String part : list.trim().split(",")) {
            String[] ends = part.split("-");
            out += ends.length == 1 ? 1 : Integer.parseInt(ends[1]) - Integer.parseInt(ends[0]) + 1;
        }
        return out;
    }

    private static int lines(String text, String start) {
        int out = 0;
        for (String line : text.split("\n")) {
            if (line.matches(start + ".*")) {
                out++;
            }
        }
        return out;
    }

    /** The values of a name in `/proc/cpuinfo`, one for each core. */
    private static String each(String text, String name) {
        List<String> out = new ArrayList<>();
        for (String line : text.split("\n")) {
            String[] pair = line.split(":", 2);
            if (pair.length == 2 && pair[0].trim().equals(name)) {
                out.add(pair[1].trim());
            }
        }
        return out.isEmpty() ? null : String.join(" ", out);
    }

    /** One file of each core. Null when a core has none. */
    private static String ofCores(String file) throws IOException {
        List<String> out = new ArrayList<>();
        for (int i = 0; Ways.exists(CORES + "cpu" + i); i++) {
            if (!Ways.exists(CORES + "cpu" + i + "/" + file)) {
                return null;
            }
            out.add(Ways.value(CORES + "cpu" + i + "/" + file));
        }
        return out.isEmpty() ? null : String.join(" ", out);
    }

    /** Designer and part from the register that names an Arm core, as `/proc/cpuinfo` writes them. */
    private static String named(int shift, int mask, int digits) throws IOException {
        String all = ofCores("regs/identification/midr_el1");
        if (all == null) {
            return null;
        }
        List<String> out = new ArrayList<>();
        for (String one : all.split(" ")) {
            out.add(String.format("0x%0" + digits + "x", Long.decode(one) >> shift & mask));
        }
        return String.join(" ", out);
    }

    static void ask(Table table, Context context) {
        processor(table);
        memory(table, context);
        storage(table, context);
    }

    private static void processor(Table table) {
        table.ask("processor.abis", "Build.SUPPORTED_ABIS", () -> String.join(",", Build.SUPPORTED_ABIS));
        Ways.property(table, "processor.abis", "ro.product.cpu.abilist");
        table.ask("processor.abis.64", "Build", () -> String.join(",", Build.SUPPORTED_64_BIT_ABIS));
        Ways.property(table, "processor.abis.64", "ro.product.cpu.abilist64");
        table.ask("processor.abis.32", "Build", () -> String.join(",", Build.SUPPORTED_32_BIT_ABIS));
        Ways.property(table, "processor.abis.32", "ro.product.cpu.abilist32");
        table.ask("processor.abi", "Build.SUPPORTED_ABIS", () -> Build.SUPPORTED_ABIS[0]);
        Ways.property(table, "processor.abi", "ro.product.cpu.abi");

        String cores = "processor.cores";
        table.ask(cores, "Runtime", () -> Runtime.getRuntime().availableProcessors());
        table.ask(cores, "sysconf of Java, all", () -> Os.sysconf(OsConstants._SC_NPROCESSORS_CONF));
        table.ask(cores, "sysconf of Java, on", () -> Os.sysconf(OsConstants._SC_NPROCESSORS_ONLN));
        table.ask(cores, "sysconf of C, all", () -> Machine.sysconf(CONFIGURED));
        table.ask(cores, "sysconf of C, on", () -> Machine.sysconf(ONLINE));
        table.ask(cores, "sched_getaffinity", Machine::affinity);
        table.ask(cores, "/proc/cpuinfo", () -> lines(Ways.file("/proc/cpuinfo"), "processor\\s*:"));
        table.ask(cores, "/proc/cpuinfo of C", () -> lines(Machine.file("/proc/cpuinfo"), "processor\\s*:"));
        table.ask(cores, "/proc/stat", () -> lines(Ways.file("/proc/stat"), "cpu[0-9]"));
        for (String list : new String[] {"possible", "present", "online"}) {
            table.ask(cores, CORES + list, () -> count(Ways.file(CORES + list)));
        }
        table.ask(cores, CORES + "cpu*", () -> new File(CORES).list((folder, name) -> name.matches("cpu[0-9]+")).length);

        table.ask("processor.implementers", "/proc/cpuinfo", () -> each(Ways.file("/proc/cpuinfo"), "CPU implementer"));
        table.ask("processor.implementers", "midr_el1", () -> named(24, 0xff, 2));
        table.ask("processor.parts", "/proc/cpuinfo", () -> each(Ways.file("/proc/cpuinfo"), "CPU part"));
        table.ask("processor.parts", "midr_el1", () -> named(4, 0xfff, 3));
        table.ask("processor.hardware", "/proc/cpuinfo", () -> each(Ways.file("/proc/cpuinfo"), "Hardware"));
        table.ask("processor.max_khz", "cpuinfo_max_freq", () -> ofCores("cpufreq/cpuinfo_max_freq"));
        table.ask("processor.max_khz", "scaling_max_freq", () -> ofCores("cpufreq/scaling_max_freq"));
        table.ask("processor.min_khz", "cpuinfo_min_freq", () -> ofCores("cpufreq/cpuinfo_min_freq"));
        table.ask("processor.min_khz", "scaling_min_freq", () -> ofCores("cpufreq/scaling_min_freq"));
        features(table);
    }

    /** The bits of `AT_HWCAP` on arm64 in their order, as `/proc/cpuinfo` names them. */
    private static final String[] FEATURES = {"fp", "asimd", "evtstrm", "aes", "pmull", "sha1", "sha2", "crc32", "atomics",
        "fphp", "asimdhp", "cpuid", "asimdrdm", "jscvt", "fcma", "lrcpc", "dcpop", "sha3", "sm3", "sm4", "asimddp", "sha512",
        "sve", "asimdfhm", "dit", "uscat", "ilrcpc", "flagm", "ssbs", "sb", "paca", "pacg"};

    private static void features(Table table) {
        if (!Os.uname().machine.equals("aarch64")) {
            return;
        }
        table.ask("processor.features", "getauxval", () -> {
            long bits = Machine.auxiliary(16);
            List<String> out = new ArrayList<>();
            for (int i = 0; i < FEATURES.length; i++) {
                if ((bits >> i & 1) != 0) {
                    out.add(FEATURES[i]);
                }
            }
            return String.join(" ", out);
        });
        table.ask("processor.features", "/proc/cpuinfo", () -> {
            List<String> out = new ArrayList<>();
            List<String> shown = List.of(each(Ways.file("/proc/cpuinfo"), "Features").split("\\s+"));
            for (String one : FEATURES) {
                if (shown.contains(one)) {
                    out.add(one);
                }
            }
            return String.join(" ", out);
        });
    }

    private static long inMemory(String name) throws IOException {
        for (String line : Ways.file("/proc/meminfo").split("\n")) {
            if (line.startsWith(name + ":")) {
                return Long.parseLong(line.replaceAll("[^0-9]", "")) * 1024;
            }
        }
        throw new IOException("no " + name);
    }

    private static void memory(Table table, Context context) {
        ActivityManager manager = context.getSystemService(ActivityManager.class);
        ActivityManager.MemoryInfo info = new ActivityManager.MemoryInfo();
        manager.getMemoryInfo(info);
        String total = "memory.total_bytes";
        table.ask(total, "MemoryInfo.totalMem", () -> info.totalMem);
        table.ask(total, "/proc/meminfo", () -> inMemory("MemTotal"));
        table.ask(total, "sysconf of Java", () -> Os.sysconf(OsConstants._SC_PHYS_PAGES) * Os.sysconf(OsConstants._SC_PAGESIZE));
        table.ask(total, "sysconf of C", () -> Machine.sysconf(PAGES) * Machine.sysconf(PAGE_SIZE));
        table.ask(total, "sysinfo", () -> Machine.sysinfo(0));
        String free = "memory.available_bytes";
        table.ask(free, "MemoryInfo.availMem", () -> near(info.availMem, info.availMem, 0));
        table.ask(free, "/proc/meminfo", () -> near(info.availMem, inMemory("MemAvailable"), 0.1));
        table.ask("memory.is_in_use", "/proc/meminfo", () -> inMemory("MemAvailable") < inMemory("MemTotal") * 0.95);
        table.ask("memory.is_in_use", Phone.REAL, () -> true);
        table.ask("memory.is_low_ram", "ActivityManager", manager::isLowRamDevice);
        table.ask("memory.is_low_ram", "ro.config.low_ram", () -> "true".equals(Ways.getprop("ro.config.low_ram")));
        table.ask("memory.heap_growth_limit_mb", "getMemoryClass", manager::getMemoryClass);
        table.ask("memory.heap_growth_limit_mb", "Runtime.maxMemory", () -> Runtime.getRuntime().maxMemory() >> 20);
        table.ask("memory.heap_growth_limit_mb", "dalvik.vm.heapgrowthlimit", () -> megabytes("dalvik.vm.heapgrowthlimit"));
        table.ask("memory.heap_size_mb", "getLargeMemoryClass", manager::getLargeMemoryClass);
        table.ask("memory.heap_size_mb", "dalvik.vm.heapsize", () -> megabytes("dalvik.vm.heapsize"));
        table.ask("memory.web_gb", "from MemTotal", () -> forPages(inMemory("MemTotal")));
    }

    private static String megabytes(String property) throws IOException {
        String value = Ways.getprop(property);
        return value == null ? null : value.replaceAll("m$", "");
    }

    /** `navigator.deviceMemory` of a phone with so much memory: the nearest power of two in gigabytes, at most 8. */
    private static String forPages(long bytes) {
        double megabytes = bytes / 1048576.0;
        double low = Math.pow(2, Math.floor(Math.log(megabytes) / Math.log(2)));
        double nearest = megabytes - low <= 2 * low - megabytes ? low : 2 * low;
        double out = Math.min(nearest / 1024, 8);
        return out >= 1 ? String.valueOf((int) out) : String.valueOf(out);
    }

    private static void storage(Table table, Context context) {
        String data = context.getFilesDir().getPath();
        StatFs own = new StatFs(data);
        String total = "memory.storage_total_bytes";
        table.ask(total, "StatFs", own::getTotalBytes);
        table.ask(total, "StatFs of /data", () -> new StatFs("/data").getTotalBytes());
        table.ask(total, "File.getTotalSpace", () -> new File(data).getTotalSpace());
        table.ask(total, "statfs of C", () -> Machine.storage("/data", 0));
        table.ask(total, "df", () -> Long.parseLong(Ways.run("df", "-k", "/data").split("\n")[1].trim().split("\\s+")[1]) * 1024);
        table.ask("memory.shared_total_bytes", "StatFs", () -> new StatFs("/storage/emulated/0").getTotalBytes());
        table.ask("memory.shared_total_bytes", "StatFs of /data", own::getTotalBytes);
        table.text("StatFs of /", () -> new StatFs("/").getTotalBytes() / 1024 + " " + new StatFs("/").getAvailableBytes() / 1024);
        StorageStatsManager stats = context.getSystemService(StorageStatsManager.class);
        String free = "memory.storage_free_bytes";
        long first = own.getAvailableBytes();
        table.ask(free, "StatFs", () -> near(first, first, 0));
        table.ask(free, "File.getUsableSpace", () -> near(first, new File(data).getUsableSpace(), 0.05));
        table.ask(free, "statfs of C", () -> near(first, Machine.storage("/data", 1), 0.05));
        table.ask(free, "StorageStatsManager", () -> near(first, stats.getFreeBytes(StorageManager.UUID_DEFAULT), 0.05));
    }
}
