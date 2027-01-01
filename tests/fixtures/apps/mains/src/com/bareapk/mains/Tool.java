package com.bareapk.mains;

import android.os.IBinder;
import android.os.Process;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.InputEvent;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStreamReader;
import java.lang.reflect.Method;
import java.util.Arrays;

/** What a shell starts with `app_process`. It has no application, and its own static fields. */
public class Tool {
    public static void main(String[] words) throws Exception {
        switch (words[0]) {
            case "who" -> {
                boolean isUser = words.length < 2 || Process.myUid() == Integer.parseInt(words[1]);
                // Both need files of the platform.
                String language = new android.icu.util.ULocale("de").getDisplayLanguage(android.icu.util.ULocale.ENGLISH);
                int hours = java.util.TimeZone.getTimeZone("Asia/Tokyo").getRawOffset() / 3_600_000;
                System.out.println(language + " " + hours + ", user " + isUser + ", " + (Mains.wasHere ? "same" : "other") + " process, looper " + (android.os.Looper.myLooper() != null));
            }
            case "words" -> {
                System.out.println(words.length + " " + Arrays.toString(words) + " in " + new File("").getAbsolutePath());
                System.out.println("user " + Process.myUid() + ", input " + new BufferedReader(new InputStreamReader(System.in)).readLine());
                System.err.println("an error");
                System.exit(7);
            }
            case "late" -> new Thread(() -> {
                SystemClock.sleep(100);
                System.out.println("from another thread");
            }).start();
            case "crash" -> throw new IllegalStateException("on purpose");
            case "key" -> press(KeyEvent.KEYCODE_STAR);
            case "sleep" -> {
                System.out.println("sleeps");
                SystemClock.sleep(60_000);
            }
            default -> throw new IOException("what is " + words[0]);
        }
    }

    /** Asks the service for input of the device, as tools do. Its interface is hidden from apps. */
    private static void press(int code) throws Exception {
        IBinder service = (IBinder) Class.forName("android.os.ServiceManager").getMethod("getService", String.class).invoke(null, "input");
        Object input = Class.forName("android.hardware.input.IInputManager$Stub").getMethod("asInterface", IBinder.class).invoke(null, service);
        Method inject = Class.forName("android.hardware.input.IInputManager").getMethod("injectInputEvent", InputEvent.class, int.class);
        long now = SystemClock.uptimeMillis();
        for (int action : new int[] {KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP}) {
            KeyEvent event = new KeyEvent(now, now, action, code, 0, 0, KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD);
            System.out.println("key " + inject.invoke(input, event, 2));
        }
    }
}
