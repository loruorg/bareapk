package com.bareapk.clocks;

import android.app.Activity;
import android.app.AlarmManager;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.database.Cursor;
import android.database.sqlite.SQLiteDatabase;
import android.location.Location;
import android.location.LocationManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.os.SystemClock;
import android.util.Log;

import java.io.File;
import java.time.Instant;
import java.util.Calendar;
import java.util.Date;
import java.util.Set;
import java.util.TreeSet;
import java.util.concurrent.Callable;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.locks.Condition;
import java.util.concurrent.locks.LockSupport;
import java.util.concurrent.locks.ReentrantLock;

/** Asks for the time in each way that an app has, on a phone whose clock is ten years behind and that has been on since 2015. */
public class Clocks extends Activity {
    private static final long STARTED = 1_420_070_400_000L;
    private static final int SECOND = 1000;
    private static final int MINUTE = 60 * SECOND;
    /** For clocks with whole seconds. Some of them also read a coarser clock, so one second is not enough. */
    private static final int WHOLE = 2 * SECOND;
    private static final int MOMENT = 200;

    private final Set<String> heard = new TreeSet<>();
    private int asked;
    private int others;
    private StringBuilder wrong;

    static {
        System.loadLibrary("clocks");
    }

    static native long read(int which);

    static native long changed(String path);

    static native void await(int how, int moment);

    private interface Wait {
        void run() throws Exception;
    }

    private static void log(String text) {
        Log.i("Clocks", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                hear("time");
            }
        }, new IntentFilter(Intent.ACTION_TIME_CHANGED));
        new Thread(() -> {
            say();
            // Far away by its clock, until somebody sets that forward by an hour.
            getSystemService(AlarmManager.class).setExact(AlarmManager.RTC, System.currentTimeMillis() + 50 * MINUTE, "hour",
                    () -> hear("alarm"), new Handler(Looper.getMainLooper()));
            log("waits for a change");
        }).start();
    }

    /** The order of the two is not fixed on a phone either. */
    private void hear(String news) {
        heard.add(news);
        if (heard.size() == 2) {
            log("heard " + heard);
            new Thread(this::say).start();
        }
    }

    private void say() {
        long now = System.currentTimeMillis();
        log("after the start " + (now > STARTED) + ", before 2026 " + (now < 1_767_225_600_000L));
        log("on since the given time " + Math.round((now - SystemClock.elapsedRealtime() - STARTED) / 1000.0) + " s");
        begin();
        wall();
        end("on the wall");
        begin();
        sinceStart();
        end("since the start");
        begin();
        waits();
        end("waits");
    }

    private void begin() {
        asked = others = 0;
        wrong = new StringBuilder();
    }

    private void end(String what) {
        log(asked + " " + what + ", " + others + " wrong" + wrong);
    }

    /** Whether a clock shows the same as another one, which is asked before and after it. */
    private void compare(String name, Callable<Long> other, int coarse, Callable<Long> clock) {
        asked++;
        String problem;
        try {
            long before = other.call();
            long shown = clock.call();
            long after = other.call();
            if (shown >= before - coarse && shown <= after + coarse) {
                return;
            }
            problem = (shown - before) + " ms";
        } catch (Exception e) {
            problem = e.toString();
        }
        others++;
        wrong.append(", ").append(name).append(' ').append(problem);
    }

    private void onWall(String name, int coarse, Callable<Long> clock) {
        compare(name, System::currentTimeMillis, coarse, clock);
    }

    private void wall() {
        onWall("Instant", 2, () -> Instant.now().toEpochMilli());
        onWall("Date", 2, () -> new Date().getTime());
        onWall("Calendar", 2, () -> Calendar.getInstance().getTimeInMillis());
        onWall("network", WHOLE, () -> SystemClock.currentNetworkTimeClock().millis());
        onWall("satellites", WHOLE, () -> SystemClock.currentGnssTimeClock().millis());
        onWall("position", MINUTE, () -> position().getTime());
        onWall("package", 24 * 60 * MINUTE, () -> getPackageManager().getPackageInfo(getPackageName(), 0).lastUpdateTime);
        onWall("database", WHOLE, Clocks::database);
        onWall("shell", WHOLE, () -> shell("date +%s"));
        onWall("new file", WHOLE, () -> newFile().lastModified());
        onWall("new file in C", WHOLE, () -> changed(newFile().getPath()));
        onWall("new file in the shell", WHOLE, () -> shell("stat -c %Y " + newFile()));
        onWall("dated file", 2, () -> {
            File file = newFile();
            long now = System.currentTimeMillis();
            // By one day, which a wrong sign would show.
            file.setLastModified(now - 24 * 60 * MINUTE);
            return file.lastModified() + 24 * 60 * MINUTE;
        });
        for (int which = 0; which <= 4; which++) {
            int one = which;
            onWall("C " + which, which == 4 ? WHOLE : 20, () -> read(one));
        }
    }

    private void sinceStart() {
        compare("uptime", SystemClock::elapsedRealtime, SECOND, SystemClock::uptimeMillis);
        compare("nanos", SystemClock::uptimeMillis, 2, () -> System.nanoTime() / 1_000_000);
        compare("elapsed nanos", SystemClock::elapsedRealtime, 2, () -> SystemClock.elapsedRealtimeNanos() / 1_000_000);
        compare("process", SystemClock::elapsedRealtime, 10 * MINUTE, Process::getStartElapsedRealtime);
        compare("position", SystemClock::elapsedRealtime, MINUTE, () -> position().getElapsedRealtimeMillis());
        for (int which = 10; which <= 17; which++) {
            int one = which;
            compare("C " + which, which < 14 ? SystemClock::uptimeMillis : SystemClock::elapsedRealtime,
                    which < 16 ? 20 : WHOLE, () -> read(one));
        }
    }

    private void waits() {
        takes("sleep", () -> Thread.sleep(MOMENT));
        takes("park", () -> LockSupport.parkUntil(System.currentTimeMillis() + MOMENT));
        takes("condition", () -> {
            ReentrantLock lock = new ReentrantLock();
            Condition never = lock.newCondition();
            lock.lock();
            while (never.awaitUntil(new Date(System.currentTimeMillis() + MOMENT))) {
                Thread.yield();
            }
            lock.unlock();
        });
        takes("handler", () -> {
            CountDownLatch done = new CountDownLatch(1);
            new Handler(Looper.getMainLooper()).postAtTime(done::countDown, SystemClock.uptimeMillis() + MOMENT);
            done.await();
        });
        takes("alarm", () -> {
            CountDownLatch done = new CountDownLatch(1);
            getSystemService(AlarmManager.class).setExact(AlarmManager.RTC_WAKEUP, System.currentTimeMillis() + MOMENT, "soon",
                    done::countDown, new Handler(Looper.getMainLooper()));
            done.await();
        });
        for (int how = 0; how <= 3; how++) {
            int one = how;
            takes("C " + how, () -> await(one, MOMENT));
        }
    }

    /** A clock that is years away from the one of the computer must not make a wait longer or shorter. */
    private void takes(String name, Wait wait) {
        asked++;
        long before = System.nanoTime();
        try {
            wait.run();
        } catch (Exception e) {
            wrong.append(", ").append(e);
        }
        long took = (System.nanoTime() - before) / 1_000_000;
        if (took < MOMENT - 5 || took > 10 * SECOND) {
            others++;
            wrong.append(", ").append(name).append(' ').append(took).append(" ms");
        }
    }

    private Location position() {
        return getSystemService(LocationManager.class).getLastKnownLocation("gps");
    }

    private File newFile() throws Exception {
        return File.createTempFile("new", null, getCacheDir());
    }

    private static long database() {
        try (SQLiteDatabase all = SQLiteDatabase.create(null);
                Cursor row = all.rawQuery("SELECT strftime('%s', 'now')", null)) {
            row.moveToFirst();
            return Long.parseLong(row.getString(0)) * 1000;
        }
    }

    private static long shell(String line) throws Exception {
        java.lang.Process program = Runtime.getRuntime().exec(new String[] {"sh", "-c", line});
        return Long.parseLong(new String(program.getInputStream().readAllBytes()).trim()) * 1000;
    }
}
