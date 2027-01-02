package com.bareapk.mains;

import android.graphics.Bitmap;
import android.graphics.Rect;
import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.MediaRecorder;
import android.os.Binder;
import android.os.IBinder;
import android.os.Parcel;
import android.os.Process;
import android.os.RemoteException;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.InputEvent;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStreamReader;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.Arrays;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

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
            case "picture" -> System.out.println(picture());
            case "sound" -> System.out.println(sound());
            case "turn" -> System.out.println(turn());
            case "sleep" -> {
                System.out.println("sleeps");
                SystemClock.sleep(60_000);
            }
            default -> throw new IOException("what is " + words[0]);
        }
    }

    /** A part of the screen. The window manager takes it, and the listener of this process gets it. */
    static String picture() {
        try {
            Class<?> capture = Class.forName("android.window.ScreenCapture"), arguments = Class.forName("android.window.ScreenCapture$CaptureArgs");
            Object builder = Class.forName("android.window.ScreenCapture$CaptureArgs$Builder").getConstructor().newInstance();
            builder = builder.getClass().getMethod("setSourceCrop", Rect.class).invoke(builder, new Rect(0, 300, 40, 320));
            Object wish = builder.getClass().getMethod("build").invoke(builder);
            Object listener = capture.getMethod("createSyncCaptureListener").invoke(null);
            Class<?> type = Class.forName("android.view.IWindowManager");
            type.getMethod("captureDisplay", int.class, arguments, Class.forName("android.window.ScreenCapture$ScreenCaptureListener"))
                    .invoke(service("window", type.getName()), 0, wish, listener);
            Method get = listener.getClass().getMethod("getBuffer");
            get.setAccessible(true);
            Object buffer = get.invoke(listener);
            if (buffer == null) return "no picture";
            Bitmap picture = (Bitmap) buffer.getClass().getMethod("asBitmap").invoke(buffer);
            Bitmap copy = picture.copy(Bitmap.Config.ARGB_8888, false);
            return copy.getWidth() + " " + copy.getHeight() + " " + Integer.toHexString(copy.getPixel(5, 5));
        } catch (InvocationTargetException e) {
            return e.getCause().getClass().getSimpleName();
        } catch (ReflectiveOperationException e) {
            return e.toString();
        }
    }

    /** What the device plays. A phone gives that to the shell, and then its loudspeaker is silent. */
    private static String sound() throws Exception {
        int rate = 44_100, channels = AudioFormat.CHANNEL_IN_STEREO, bits = AudioFormat.ENCODING_PCM_16BIT;
        int size = 4 * AudioRecord.getMinBufferSize(rate, channels, bits);
        AudioRecord recorder = new AudioRecord(MediaRecorder.AudioSource.REMOTE_SUBMIX, rate, channels, bits, size);
        if (recorder.getState() != AudioRecord.STATE_INITIALIZED) return "no recorder";
        recorder.startRecording();
        press(KeyEvent.KEYCODE_POUND);
        short[] part = new short[2 * rate / 10];
        int turns = 0;
        for (int n = 0; n < 50; n++) {
            recorder.read(part, 0, part.length);
            int loudest = 0;
            turns = 0;
            for (int at = 2; at < part.length; at += 2) {
                loudest = Math.max(loudest, Math.abs(part[at]));
                if (part[at] >= 0 != part[at - 2] >= 0) turns++;
            }
            // Two for each wave.
            if (loudest > 300 && Math.abs(turns - 100) <= 2) return "hears the tone of the app";
        }
        return "hears something else, " + turns;
    }

    /** Turns the device, lets it go and turns it back, as tools do that show the screen on a computer. */
    private static String turn() throws Exception {
        LinkedBlockingQueue<Integer> heard = new LinkedBlockingQueue<>();
        IBinder ear = new Binder() {
            @Override protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) throws RemoteException {
                if (code != FIRST_CALL_TRANSACTION) return super.onTransact(code, data, reply, flags);
                data.enforceInterface("android.view.IRotationWatcher");
                heard.add(data.readInt());
                return true;
            }
        };
        Object watcher = Class.forName("android.view.IRotationWatcher$Stub").getMethod("asInterface", IBinder.class).invoke(null, ear);
        Object windows = service("window", "android.view.IWindowManager");
        Class<?> type = Class.forName("android.view.IWindowManager");
        Method freeze = type.getMethod("freezeRotation", int.class), isFrozen = type.getMethod("isRotationFrozen");
        Object before = type.getMethod("watchRotation", Class.forName("android.view.IRotationWatcher"), int.class).invoke(windows, watcher, 0);
        freeze.invoke(windows, 1);
        String result = before + ", turned " + heard.poll(10, TimeUnit.SECONDS) + ", frozen " + isFrozen.invoke(windows);
        type.getMethod("thawRotation").invoke(windows);
        result += " " + isFrozen.invoke(windows);
        freeze.invoke(windows, 0);
        return result + ", turned " + heard.poll(10, TimeUnit.SECONDS);
    }

    private static Object service(String name, String type) throws ReflectiveOperationException {
        IBinder service = (IBinder) Class.forName("android.os.ServiceManager").getMethod("getService", String.class).invoke(null, name);
        return Class.forName(type + "$Stub").getMethod("asInterface", IBinder.class).invoke(null, service);
    }

    /** Asks the service for input of the device, as tools do. Its interface is hidden from apps. */
    private static void press(int code) throws Exception {
        Object input = service("input", "android.hardware.input.IInputManager");
        Method inject = Class.forName("android.hardware.input.IInputManager").getMethod("injectInputEvent", InputEvent.class, int.class);
        long now = SystemClock.uptimeMillis();
        for (int action : new int[] {KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP}) {
            KeyEvent event = new KeyEvent(now, now, action, code, 0, 0, KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD);
            System.out.println("key " + inject.invoke(input, event, 2));
        }
    }
}
