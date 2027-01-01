package com.bareapk.calls;

import static com.bareapk.calls.Far.say;

import android.app.Activity;
import android.app.ActivityManager;
import android.app.job.JobInfo;
import android.app.job.JobScheduler;
import android.content.BroadcastReceiver;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.ServiceConnection;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.hardware.HardwareBuffer;
import android.os.Binder;
import android.os.Bundle;
import android.os.DeadObjectException;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.Parcel;
import android.os.ParcelFileDescriptor;
import android.os.PersistableBundle;
import android.os.Process;
import android.os.RemoteException;
import java.io.InputStream;

/** Binds a service in another process and calls it. */
public class Calls extends Activity {
    private final Handler main = new Handler(Looper.getMainLooper());
    private final Thread thread = Looper.getMainLooper().getThread();
    private Link link;

    /** Writes what a call needs, and reads what it gives. */
    private interface Part {
        void run(Parcel parcel) throws Exception;
    }

    private class Link implements ServiceConnection {
        final Runnable next;
        IBinder binder;

        Link(String kind, Runnable next) {
            this.next = next;
            Intent intent = new Intent(Calls.this, Far.class).setAction(kind).putExtra("kind", kind);
            say("bind " + kind + " " + bindService(intent, this, Context.BIND_AUTO_CREATE));
        }

        @Override public void onServiceConnected(ComponentName name, IBinder binder) {
            this.binder = binder;
            say("connected " + name.getShortClassName() + " " + binder.getClass().getSimpleName() + ", main thread "
                    + (Thread.currentThread() == thread));
            next.run();
        }

        @Override public void onServiceDisconnected(ComponentName name) {
            say("disconnected " + name.getShortClassName());
            unbindService(this);
            main.postDelayed(Calls.this::messages, 600);
        }
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        link = new Link("binder", this::calls);
    }

    private void call(int code, Part write, Part read) {
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(Far.NAME);
            write.run(data);
            link.binder.transact(code, data, reply, 0);
            reply.readException();
            read.run(reply);
        } catch (Exception e) {
            say("call " + (code - Far.WHO) + " threw " + e);
        } finally {
            reply.recycle();
            data.recycle();
        }
    }

    private void calls() {
        IBinder far = link.binder;
        Binder mine = new Binder() {
            @Override protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) {
                say("called back with " + data.readInt() + " on the thread that waits " + (Thread.currentThread() == thread)
                        + ", other caller " + (getCallingPid() != Process.myPid()));
                reply.writeInt(41);
                return true;
            }
        };
        try {
            say("interface " + far.getInterfaceDescriptor() + ", alive " + far.isBinderAlive() + " " + far.pingBinder()
                    + ", local " + far.queryLocalInterface(Far.NAME));
            say("unknown call " + far.transact(Far.END + 50, Parcel.obtain(), Parcel.obtain(), 0));
        } catch (RemoteException e) {
            say("lost " + e);
        }
        call(Far.WHO, data -> data.writeInt(Process.myPid()), reply -> say(reply.readString()));
        say("own caller again " + (Binder.getCallingPid() == Process.myPid()));
        call(Far.BACK, data -> data.writeStrongBinder(mine), reply -> say("back gives " + reply.readInt()));
        call(Far.FAIL, data -> { }, reply -> say("no error"));
        call(Far.HOME, data -> data.writeStrongBinder(mine),
                reply -> say("home " + (reply.readStrongBinder() == mine) + ", same proxy " + (reply.readStrongBinder() == far)));
        file();
        picture();
        large();
        try {
            IBinder.DeathRecipient kept = () -> main.postDelayed(this::dead, 200);
            IBinder.DeathRecipient gone = () -> say("this one was taken back");
            far.linkToDeath(gone, 0);
            far.linkToDeath(kept, 0);
            say("unlink " + far.unlinkToDeath(gone, 0));
            far.unlinkToDeath(gone, 0);
        } catch (Exception e) {
            say("link threw " + e);
        }
        call(Far.END, data -> { }, reply -> say("no end"));
    }

    private void file() {
        try {
            ParcelFileDescriptor[] pipe = ParcelFileDescriptor.createPipe();
            call(Far.FILE, data -> pipe[1].writeToParcel(data, 0), reply -> pipe[1].close());
            try (InputStream in = new ParcelFileDescriptor.AutoCloseInputStream(pipe[0])) {
                byte[] text = new byte[32];
                int length = in.read(text);
                say("file says " + new String(text, 0, length) + ", then " + in.read(text));
            }
        } catch (Exception e) {
            say("lost " + e);
        }
    }

    private void picture() {
        long usage = HardwareBuffer.USAGE_GPU_SAMPLED_IMAGE | HardwareBuffer.USAGE_GPU_COLOR_OUTPUT;
        try (HardwareBuffer buffer = HardwareBuffer.create(8, 4, HardwareBuffer.RGBA_8888, 1, usage)) {
            Far.paint(buffer, Color.GREEN);
            call(Far.PICTURE, data -> buffer.writeToParcel(data, 0), reply -> say(reply.readString() + ", then it is "
                    + Integer.toHexString(Far.pixel(buffer)) + ", same number " + (reply.readLong() == buffer.getId())));
        }
    }

    /** As much as the screen of a device, which is more than a call may have. */
    private void large() {
        Bitmap bitmap = Bitmap.createBitmap(1080, 2400, Bitmap.Config.ARGB_8888);
        bitmap.eraseColor(Color.CYAN);
        call(Far.LARGE, data -> bitmap.writeToParcel(data, 0), reply -> {
            String text = reply.readString();
            Bitmap back = Bitmap.CREATOR.createFromParcel(reply);
            say(text + ", back with " + Integer.toHexString(back.getPixel(0, 0)) + " " + Integer.toHexString(back.getPixel(1, 0)));
        });
    }

    private void dead() {
        IBinder far = link.binder;
        say("the other process is dead, alive " + far.isBinderAlive() + " " + far.pingBinder());
        try {
            far.linkToDeath(() -> { }, 0);
        } catch (DeadObjectException e) {
            say("no link to the dead");
        } catch (RemoteException e) {
            say("lost " + e);
        }
    }

    /** The system binds a service for a job, and lets it go when the job says that it is done. */
    private void work() {
        PersistableBundle extras = new PersistableBundle();
        extras.putString("text", "hello");
        JobInfo job = new JobInfo.Builder(4, new ComponentName(this, Work.class)).setExtras(extras).setMinimumLatency(10).build();
        say("scheduled " + getSystemService(JobScheduler.class).schedule(job));
        main.postDelayed(this::again, 1500);
    }

    /** How much another process matters. One whose service this one holds matters as much as this one. */
    private int importance(String process) {
        for (ActivityManager.RunningAppProcessInfo info : getSystemService(ActivityManager.class).getRunningAppProcesses()) {
            if (info.processName.endsWith(":" + process)) return info.importance;
        }
        return 0;
    }

    /** A service whose process dies comes back when it is still wanted. */
    private void again() {
        bindService(new Intent(this, Again.class), new ServiceConnection() {
            private int count;

            @Override public void onServiceConnected(ComponentName name, IBinder binder) {
                if (++count == 1) {
                    say("again connected");
                    startService(new Intent(Calls.this, Again.class).setAction("first"));
                    return;
                }
                ServiceConnection connection = this;
                main.postDelayed(() -> {
                    say("again connected, alive " + binder.isBinderAlive() + ", importance " + importance("again"));
                    unbindService(connection);
                    registerReceiver(new BroadcastReceiver() {
                        @Override public void onReceive(Context context, Intent intent) {
                            say("again is over");
                            unregisterReceiver(this);
                        }
                    }, new IntentFilter(Again.OVER), RECEIVER_NOT_EXPORTED);
                    say("again stopped " + stopService(new Intent(Calls.this, Again.class)));
                }, 500);
            }

            @Override public void onServiceDisconnected(ComponentName name) {
                say("again gone");
            }
        }, Context.BIND_AUTO_CREATE);
    }

    private void messages() {
        link = new Link("messenger", () -> {
            Messenger far = new Messenger(link.binder);
            Messenger near = new Messenger(new Handler(Looper.getMainLooper(), message -> {
                say("answer " + message.what + " with " + message.arg1);
                if (message.what == 103) {
                    unbindService(link);
                    say("unbound");
                    main.postDelayed(this::work, 600);
                }
                return true;
            }));
            try {
                for (int i = 1; i <= 3; i++) {
                    Message message = Message.obtain(null, i, i * 10, 0);
                    Bundle data = new Bundle();
                    data.putString("text", "rose " + i);
                    message.setData(data);
                    message.replyTo = i == 3 ? near : null;
                    far.send(message);
                }
            } catch (RemoteException e) {
                say("lost " + e);
            }
        });
    }
}
