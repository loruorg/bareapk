package com.bareapk.prompt;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.ParcelFileDescriptor;
import android.os.Process;
import android.os.RemoteException;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.system.StructPollfd;
import android.util.Log;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** Types into a shell and reads what comes back. */
public final class Prompt extends Activity {
    static {
        System.loadLibrary("prompt");
    }

    private final StringBuilder screen = new StringBuilder();
    private FileInputStream from;
    private OutputStream to;

    static native int start(int master, String folder);

    private static native String name(int master);

    private static native int size(int master, int columns, int rows);

    static native int end(int pid);

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        new Thread(() -> {
            try {
                talk();
                apart();
            } catch (Exception e) {
                Log.i("Prompt", "failed " + e);
            }
        }).start();
    }

    static ParcelFileDescriptor terminal() throws IOException {
        return ParcelFileDescriptor.open(new File("/dev/ptmx"), ParcelFileDescriptor.MODE_READ_WRITE);
    }

    private static boolean lives(int pid) {
        try {
            Os.kill(pid, 0);
            return true;
        } catch (ErrnoException e) {
            return false;
        }
    }

    /** Another process of the app opens a terminal with a shell and ends. Neither of them may stay. */
    private void apart() throws Exception {
        CountDownLatch gone = new CountDownLatch(1);
        int[] shell = new int[1];
        Messenger answer = new Messenger(new Handler(Looper.getMainLooper(), message -> {
            shell[0] = message.arg1;
            if (message.arg2 == 0) gone.countDown();
            return true;
        }));
        ServiceConnection room = new ServiceConnection() {
            @Override
            public void onServiceConnected(ComponentName name, IBinder binder) {
                Message begin = Message.obtain(null, 0, Process.myPid(), 0);
                begin.replyTo = answer;
                try {
                    new Messenger(binder).send(begin);
                } catch (RemoteException e) {
                    Log.i("Prompt", "failed " + e);
                }
            }

            @Override
            public void onServiceDisconnected(ComponentName name) {
                gone.countDown();
            }
        };
        bindService(new Intent(this, Room.class), room, BIND_AUTO_CREATE);
        boolean ended = gone.await(20, TimeUnit.SECONDS);
        unbindService(room);
        for (int i = 0; i < 100 && lives(shell[0]); i++) Thread.sleep(50);
        Log.i("Prompt", "another process " + ended + " with a shell " + (shell[0] > 0) + " that lives " + lives(shell[0]));
        // The news can come before the last file is closed.
        String name = "";
        for (int i = 0; i < 100 && !name.equals("/dev/pts/0"); i++) {
            Thread.sleep(50);
            ParcelFileDescriptor master = terminal();
            name = name(master.getFd());
            master.close();
        }
        Log.i("Prompt", "the next terminal " + name);
    }

    private void talk() throws Exception {
        try (FileOutputStream out = openFileOutput("start.sh", MODE_PRIVATE)) {
            out.write("rose=red\n".getBytes(StandardCharsets.UTF_8));
        }
        ParcelFileDescriptor master = terminal();
        Log.i("Prompt", "terminal " + Os.isatty(master.getFileDescriptor()));
        size(master.getFd(), 60, 20);
        int pid = start(master.getFd(), getFilesDir().getPath());
        from = new ParcelFileDescriptor.AutoCloseInputStream(master.dup());
        to = new ParcelFileDescriptor.AutoCloseOutputStream(master.dup());
        // The line can be changed: a letter goes, and the cursor moves back.
        ask("echo $ros\177se $((6*7))\r", "red 42");
        ask("echo $COLUMNS $LINES\r", "60 20");
        size(master.getFd(), 90, 30);
        ask("echo $COLUMNS $LINES\r", "90 30");
        ask("stty size\r", "30 90");
        ask("tty\r", "/dev/pts/0");
        ask("read word; echo got $word\r", null);
        ask("two words\r", "got two words");
        // Control and C ends a command that waits, one that runs, and a program, and the shell goes on.
        ask("cat\r", null);
        ask("line\r", "line");
        ask("\003", null);
        ask("echo code $?\r", "code 130");
        ask("while true; do sleep 1; done; echo never\r", null);
        ask("\003", null);
        ask("echo code $?\r", "code 130");
        ask("exit 5\r", null);
        Log.i("Prompt", "ended with " + end(pid));
        try {
            while (from.read() >= 0) {}
            Log.i("Prompt", "the end");
        } catch (IOException e) {
            Log.i("Prompt", "nobody writes any more");
        }
        // The next shell hears that its screen has gone.
        master.close();
        from.close();
        to.close();
        master = terminal();
        pid = start(master.getFd(), getFilesDir().getPath());
        Thread.sleep(50);
        master.close();
        Log.i("Prompt", "without a screen " + end(pid));
    }

    /** Types something, and waits for a line on the screen. */
    private void ask(String typed, String answer) throws Exception {
        if (answer == null) {
            to.write(typed.getBytes(StandardCharsets.UTF_8));
            // The command must be there before the next key comes.
            Thread.sleep(300);
            return;
        }
        screen.setLength(0);
        to.write(typed.getBytes(StandardCharsets.UTF_8));
        byte[] part = new byte[1000];
        while (screen.indexOf("\n" + answer + "\r\n") < 0) {
            StructPollfd ready = new StructPollfd();
            ready.fd = from.getFD();
            ready.events = (short) OsConstants.POLLIN;
            if (Os.poll(new StructPollfd[] {ready}, 10_000) == 0) {
                throw new IOException("no " + answer + " in " + screen.toString().replace("\r", "<return>").replace("\n", "<line>"));
            }
            int count = from.read(part);
            if (count < 0) break;
            screen.append(new String(part, 0, count, StandardCharsets.UTF_8));
        }
        Log.i("Prompt", answer);
    }
}
