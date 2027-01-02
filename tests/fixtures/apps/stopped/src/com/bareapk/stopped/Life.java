package com.bareapk.stopped;

import android.app.Application;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.util.Log;
import java.io.File;
import java.io.FileDescriptor;
import java.io.IOException;
import java.io.RandomAccessFile;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.nio.channels.FileLock;

/**
 * Counts what a process remembers. A phone gives the app a new process after it was stopped, so each number is 1 there, and
 * nobody has the port and the lock of the process before. Its standard output is a pipe, which goes away with the process. So does
 * the program that it has started.
 */
public class Life extends Application {
    private static final int PORT = 47811;

    static int applications;
    static int pages;
    static ServerSocket server;
    static FileLock lock;

    @Override
    public void onCreate() {
        super.onCreate();
        applications++;
        Log.i("Stopped", "application " + applications);
        try {
            FileDescriptor[] pipe = Os.pipe();
            Os.dup2(pipe[1], OsConstants.STDOUT_FILENO);
        } catch (ErrnoException e) {
            Log.i("Stopped", "no pipe: " + e);
        }
        try {
            new ProcessBuilder("sleep", "1000").start();
            server = new ServerSocket(PORT, 1, InetAddress.getLoopbackAddress());
            lock = new RandomAccessFile(new File(getFilesDir(), "lock"), "rw").getChannel().tryLock();
        } catch (IOException e) {
            Log.i("Stopped", "the port is not free: " + e);
        }
        if (lock == null) {
            Log.i("Stopped", "another process has the lock");
        }
    }
}
