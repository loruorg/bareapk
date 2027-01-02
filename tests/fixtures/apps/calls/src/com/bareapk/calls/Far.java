package com.bareapk.calls;

import android.app.Application;
import android.app.Service;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.HardwareBufferRenderer;
import android.graphics.RenderNode;
import android.hardware.HardwareBuffer;
import android.os.Binder;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.Parcel;
import android.os.ParcelFileDescriptor;
import android.os.Process;
import android.os.RemoteException;
import android.util.Log;
import java.io.OutputStream;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** A service in a process of its own, which answers calls in several ways. */
public class Far extends Service {
    static final String NAME = "com.bareapk.calls.IFar";
    static final int WHO = IBinder.FIRST_CALL_TRANSACTION;
    static final int BACK = WHO + 1;
    static final int FAIL = WHO + 2;
    static final int FILE = WHO + 3;
    static final int HOME = WHO + 4;
    static final int PICTURE = WHO + 5;
    static final int LARGE = WHO + 6;
    static final int END = WHO + 7;

    static void say(String text) {
        Log.i("Calls", text);
    }

    static int pixel(HardwareBuffer buffer) {
        Bitmap shown = Bitmap.wrapHardwareBuffer(buffer, null);
        return shown.copy(Bitmap.Config.ARGB_8888, false).getPixel(2, 1);
    }

    static boolean paint(HardwareBuffer buffer, int color) {
        RenderNode node = new RenderNode("all");
        node.setPosition(0, 0, buffer.getWidth(), buffer.getHeight());
        node.beginRecording().drawColor(color);
        node.endRecording();
        CountDownLatch done = new CountDownLatch(1);
        try (HardwareBufferRenderer renderer = new HardwareBufferRenderer(buffer)) {
            renderer.setContentRoot(node);
            renderer.obtainRenderRequest().draw(Runnable::run, result -> {
                result.getFence().awaitForever();
                done.countDown();
            });
            return done.await(5, TimeUnit.SECONDS);
        } catch (InterruptedException e) {
            return false;
        }
    }

    private final Handler handler = new Handler(Looper.getMainLooper(), message -> {
        say("far message " + message.what + " with " + message.arg1 + " and " + message.getData().getString("text"));
        if (message.replyTo != null) {
            try {
                message.replyTo.send(Message.obtain(null, message.what + 100, message.arg1 * 2, 0));
            } catch (RemoteException e) {
                say("lost " + e);
            }
        }
        return true;
    });

    private final IBinder binder = new Binder() {
        {
            attachInterface(null, NAME);
        }

        @Override protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) throws RemoteException {
            if (code < WHO || code > END) {
                return super.onTransact(code, data, reply, flags);
            }
            data.enforceInterface(NAME);
            switch (code) {
                case WHO:
                    boolean isCaller = getCallingPid() == data.readInt() && getCallingUid() == Process.myUid();
                    long token = clearCallingIdentity();
                    boolean isSelf = getCallingPid() == Process.myPid();
                    restoreCallingIdentity(token);
                    boolean isBack = getCallingPid() != Process.myPid();
                    String thread = Thread.currentThread().getName();
                    reply.writeNoException();
                    reply.writeString("caller " + isCaller + ", cleared " + isSelf + ", restored " + isBack
                            + ", binder thread " + thread.startsWith("Binder:" + Process.myPid() + "_"));
                    return true;
                case BACK:
                    IBinder theirs = data.readStrongBinder();
                    Parcel question = Parcel.obtain();
                    Parcel answer = Parcel.obtain();
                    question.writeInt(20);
                    theirs.transact(FIRST_CALL_TRANSACTION, question, answer, 0);
                    reply.writeNoException();
                    reply.writeInt(answer.readInt() + 1);
                    answer.recycle();
                    question.recycle();
                    return true;
                case FAIL:
                    throw new IllegalStateException("not today");
                case FILE:
                    ParcelFileDescriptor file = ParcelFileDescriptor.CREATOR.createFromParcel(data);
                    try (OutputStream out = new ParcelFileDescriptor.AutoCloseOutputStream(file)) {
                        out.write("from far".getBytes());
                    } catch (java.io.IOException e) {
                        say("lost " + e);
                    }
                    reply.writeNoException();
                    return true;
                case HOME:
                    // The binder of the caller goes back to it.
                    reply.writeNoException();
                    reply.writeStrongBinder(data.readStrongBinder());
                    reply.writeStrongBinder(this);
                    return true;
                case PICTURE:
                    HardwareBuffer buffer = HardwareBuffer.CREATOR.createFromParcel(data);
                    int before = pixel(buffer);
                    boolean isDone = paint(buffer, Color.BLUE);
                    reply.writeNoException();
                    reply.writeString("far sees " + Integer.toHexString(before) + " and paints " + isDone);
                    reply.writeLong(buffer.getId());
                    buffer.close();
                    return true;
                case LARGE:
                    Bitmap bitmap = Bitmap.CREATOR.createFromParcel(data).copy(Bitmap.Config.ARGB_8888, true);
                    String size = bitmap.getWidth() + " by " + bitmap.getHeight();
                    int last = bitmap.getPixel(bitmap.getWidth() - 1, bitmap.getHeight() - 1);
                    bitmap.setPixel(0, 0, Color.RED);
                    reply.writeNoException();
                    reply.writeString("far gets " + size + " with " + Integer.toHexString(last));
                    bitmap.writeToParcel(reply, 0);
                    return true;
                default:
                    say("far process ends");
                    Process.killProcess(Process.myPid());
                    return true;
            }
        }
    };

    @Override public IBinder onBind(Intent intent) {
        say("far onBind " + intent.getStringExtra("kind") + " in " + Application.getProcessName());
        return "messenger".equals(intent.getStringExtra("kind")) ? new Messenger(handler).getBinder() : binder;
    }

    @Override public boolean onUnbind(Intent intent) {
        say("far onUnbind");
        return false;
    }

    @Override public void onDestroy() {
        say("far onDestroy");
    }
}
